-- 検索履歴は既定で作成者に限定する（アプリ層）。DB ではプロジェクトを分離する。
-- 子の処理段階には project_id が無いため、親の実行と同じ境界を使う。
ALTER TABLE corpus.retrieval_run ENABLE ROW LEVEL SECURITY;
CREATE POLICY retrieval_run_scope ON corpus.retrieval_run
  USING (project_id = core.current_project())
  WITH CHECK (project_id = core.current_project());
CREATE INDEX retrieval_run_author_created_idx
    ON corpus.retrieval_run (project_id, created_by, created_at DESC, id DESC);

ALTER TABLE corpus.retrieval_stage ENABLE ROW LEVEL SECURITY;
CREATE POLICY retrieval_stage_scope ON corpus.retrieval_stage
  USING (EXISTS (
    SELECT FROM corpus.retrieval_run r
     WHERE r.id = run_id AND r.project_id = core.current_project()
  ))
  WITH CHECK (EXISTS (
    SELECT FROM corpus.retrieval_run r
     WHERE r.id = run_id AND r.project_id = core.current_project()
  ));

ALTER TABLE corpus.chunk_relation ENABLE ROW LEVEL SECURITY;
CREATE POLICY chunk_relation_scope ON corpus.chunk_relation
  USING (project_id = core.current_project())
  WITH CHECK (project_id = core.current_project());

-- ログアウト通知は認証前、プロジェクト横断。発行者 + jti のダイジェストのみを保持。
CREATE TABLE core.oidc_logout_receipt (
    event_digest bytea PRIMARY KEY CHECK (octet_length(event_digest) = 32),
    valid_until timestamptz NOT NULL,
    accepted_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX oidc_logout_receipt_expiry_idx ON core.oidc_logout_receipt (valid_until);

-- ローカル運用者専用。実行権限をランタイムに付与しない。呼出元自身の権限で
-- 全所属を正しく検査できない場合は row_security=off で失敗させる。
CREATE FUNCTION core.manage_local_user(
    op text, ws text, project_code text, login text, requested_role text, new_hash text
) RETURNS uuid LANGUAGE plpgsql SECURITY INVOKER
  SET search_path = pg_catalog SET row_security = off
AS $$
DECLARE
    pid uuid;
    uid uuid;
    prior_role text;
    issued_role text;
    memberships integer;
    session_count integer := 0;
    token_count integer := 0;
    event_id uuid := gen_random_uuid();
BEGIN
    IF op IS NULL OR op NOT IN ('create','add','remove','reset','deactivate')
       OR coalesce(login, '') !~ '^[a-zA-Z0-9][a-zA-Z0-9._@+-]{0,95}$' THEN
        RAISE EXCEPTION '操作またはログイン ID が不正です';
    END IF;
    IF op IN ('create','add') THEN
        IF requested_role IS NULL OR requested_role NOT IN ('VIEWER','TESTER','DEVELOPER','ARCHITECT') THEN
            RAISE EXCEPTION '初期ロールは OWNER 以外を指定してください';
        END IF;
    ELSIF requested_role IS NOT NULL THEN
        RAISE EXCEPTION 'この操作でロールは指定できません';
    END IF;
    IF op IN ('create','reset') THEN
        IF coalesce(new_hash, '') !~ '^\$argon2id\$v=19\$m=[0-9]+,t=[0-9]+,p=[0-9]+\$[a-zA-Z0-9+/]+\$[a-zA-Z0-9+/]+$' THEN
            RAISE EXCEPTION 'Argon2id が必要です';
        END IF;
    ELSIF new_hash IS NOT NULL THEN
        RAISE EXCEPTION 'この操作でパスワードは指定できません';
    END IF;

    -- Web と同じロック順でロールの確認と変更を直列化。
    SELECT p.id INTO pid FROM core.project p JOIN core.workspace w ON w.id = p.workspace_id
        WHERE w.code = ws AND p.code = project_code AND p.deleted_at IS NULL FOR UPDATE OF p;
    IF pid IS NULL THEN
        RAISE EXCEPTION '指定された有効なプロジェクトがありません';
    END IF;

    IF op = 'create' THEN
        INSERT INTO core.app_user(login_id,display_name,password_hash)
            VALUES (login,login,new_hash) RETURNING id INTO uid;
    ELSE
        SELECT id INTO uid FROM core.app_user
         WHERE login_id=login AND is_active AND password_hash IS NOT NULL
           AND scim_deleted_at IS NULL FOR UPDATE;
        IF uid IS NULL
           OR EXISTS (SELECT FROM core.external_identity WHERE user_id=uid)
           OR EXISTS (SELECT FROM core.external_group_member WHERE user_id=uid)
           OR EXISTS (SELECT FROM core.project_member WHERE user_id=uid AND role_source<>'MANUAL') THEN
            RAISE EXCEPTION '有効なローカル専用利用者を指定してください';
        END IF;
        SELECT role INTO prior_role FROM core.project_member WHERE user_id=uid AND project_id=pid;
        SELECT count(*) INTO memberships FROM core.project_member WHERE user_id=uid;
        IF op <> 'add' AND prior_role IS NULL THEN
            RAISE EXCEPTION '指定プロジェクトの所属がありません';
        END IF;
        IF op IN ('reset','deactivate') AND memberships <> 1 THEN
            RAISE EXCEPTION '資格情報は全所属共通です。複数所属の場合は対象外です';
        END IF;
    END IF;

    IF op IN ('create','add') THEN
        INSERT INTO core.project_member(project_id,user_id,role,role_source)
            VALUES(pid,uid,requested_role,'MANUAL');
        issued_role := requested_role;
    ELSIF op = 'remove' THEN
        IF prior_role = 'OWNER' OR memberships <= 1 THEN
            RAISE EXCEPTION 'OWNER または最後の所属は解除できません。権限委譲または停止を確認してください';
        END IF;
        DELETE FROM core.project_member WHERE project_id=pid AND user_id=uid;
    ELSE
        IF op = 'deactivate' AND prior_role = 'OWNER' AND NOT EXISTS (
            SELECT FROM core.project_member m JOIN core.app_user u ON u.id = m.user_id
             WHERE m.project_id=pid AND m.role='OWNER' AND u.is_active AND m.user_id<>uid
        ) THEN
            RAISE EXCEPTION '最後の有効な OWNER は停止できません';
        END IF;
        UPDATE core.app_user
           SET password_hash=new_hash, is_active=(op='reset'), scim_version=scim_version+1
         WHERE id=uid;
        UPDATE core.session SET revoked_at=now() WHERE user_id=uid AND revoked_at IS NULL;
        GET DIAGNOSTICS session_count = ROW_COUNT;
        UPDATE core.api_token SET revoked_at=now() WHERE user_id=uid AND revoked_at IS NULL;
        GET DIAGNOSTICS token_count = ROW_COUNT;
        issued_role := prior_role;
    END IF;
    INSERT INTO core.audit_log(project_id,actor_type,actor_id,action,target_type,target_id,result,detail,trace_id)
    VALUES (pid,'SYSTEM','db:'||session_user,'local_user.'||op,'user',uid::text,'SUCCESS',
            jsonb_build_object('prior_role',prior_role,'role',issued_role,
                               'sessions_revoked',session_count,'tokens_revoked',token_count),
            event_id::text);
    RETURN event_id;
END
$$;
REVOKE ALL ON FUNCTION core.manage_local_user(text,text,text,text,text,text) FROM PUBLIC;
