//! SCIM 2.0 と IdP グループ→ロール同期の SQL。
//!
//! `external_group` / `external_group_member` は認証・認可で参照するため
//! RLS の対象外。単一プロジェクト前提なので、有効なプロジェクトが一つの場合のみ同期する。

use domain::{ProjectId, Role, UserId};
use sqlx::Row;
use uuid::Uuid;

use crate::pool::{Store, StoreError, Tx};

#[derive(Debug, Clone)]
pub struct ScimUserRow {
    pub version: i64,
    pub id: UserId,
    pub login_id: String,
    pub display_name: String,
    pub email: Option<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct ScimGroupRow {
    pub version: i64,
    pub id: Uuid,
    pub provider: String,
    pub external_id: String,
    pub display_name: String,
    pub role: Role,
    pub members: Vec<ScimUserRow>,
}

#[derive(Debug, Clone)]
pub struct MemberRow {
    pub role_source: String,
    pub user_id: UserId,
    pub login_id: String,
    pub display_name: String,
    pub email: Option<String>,
    pub is_active: bool,
    pub role: Role,
}

fn user_row(row: &sqlx::postgres::PgRow) -> ScimUserRow {
    ScimUserRow {
        version: row.get("scim_version"),
        id: UserId(row.get("id")),
        login_id: row.get("login_id"),
        display_name: row.get("display_name"),
        email: row.get("email"),
        is_active: row.get("is_active"),
    }
}

impl Store {
    /// 同一ページの総数、結果、所属を同じ時点で読む。
    pub async fn begin_directory_read(&self) -> Result<Tx<'_>, StoreError> {
        let mut tx = self.begin_unscoped().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    pub async fn page_scim_users(
        &self,
        tx: &mut Tx<'_>,
        name: Option<&str>,
        offset: i64,
        count: i64,
    ) -> Result<(i64, Vec<ScimUserRow>), StoreError> {
        let total = sqlx::query_scalar(
            "SELECT count(*) FROM core.app_user
            WHERE scim_deleted_at IS NULL AND ($1::text IS NULL OR lower(login_id) = lower($1))",
        )
        .bind(name)
        .fetch_one(&mut **tx)
        .await?;
        let rows = sqlx::query(
            "SELECT id, login_id, display_name, email, is_active, scim_version
               FROM core.app_user WHERE scim_deleted_at IS NULL AND ($1::text IS NULL OR lower(login_id) = lower($1))
              ORDER BY login_id, id LIMIT $2 OFFSET $3",
        )
        .bind(name)
        .bind(count)
        .bind(offset)
        .fetch_all(&mut **tx)
        .await?;
        Ok((total, rows.iter().map(user_row).collect()))
    }

    pub async fn find_scim_user(
        &self,
        tx: &mut Tx<'_>,
        id: UserId,
    ) -> Result<Option<ScimUserRow>, StoreError> {
        let row = sqlx::query(
            "SELECT id, login_id, display_name, email, is_active, scim_version
               FROM core.app_user WHERE id = $1 AND scim_deleted_at IS NULL",
        )
        .bind(id.0)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(user_row))
    }

    pub async fn create_scim_user(
        &self,
        tx: &mut Tx<'_>,
        login_id: &str,
        display_name: &str,
        email: Option<&str>,
        active: bool,
    ) -> Result<Option<ScimUserRow>, StoreError> {
        let row = sqlx::query(
            "INSERT INTO core.app_user (login_id, display_name, email, is_active)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (login_id) DO NOTHING
             RETURNING id, login_id, display_name, email, is_active, scim_version",
        )
        .bind(login_id)
        .bind(display_name)
        .bind(email)
        .bind(active)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(user_row))
    }

    /// 事前に読み取った版に対してのみ更新。停止も同じ経路を通す。
    pub async fn update_scim_user(
        &self,
        tx: &mut Tx<'_>,
        current: &ScimUserRow,
        display_name: &str,
        email: Option<&str>,
        active: bool,
    ) -> Result<Option<ScimUserRow>, StoreError> {
        let row = sqlx::query(
            "UPDATE core.app_user
                SET display_name = $2, email = $3, is_active = $4,
                    scim_version = scim_version + 1
              WHERE id = $1 AND scim_version = $5 AND scim_deleted_at IS NULL
              RETURNING id, login_id, display_name, email, is_active, scim_version",
        )
        .bind(current.id.0)
        .bind(display_name)
        .bind(email)
        .bind(active)
        .bind(current.version)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(user_row))
    }

    /// 監査・履歴の参照先は UUID で維持する。旧 ID は再利用せず、
    /// 新規採用時に同じログイン名を新しい UUID で登録可能にする。
    pub async fn tombstone_scim_user(
        &self,
        tx: &mut Tx<'_>,
        current: &ScimUserRow,
    ) -> Result<Option<i64>, StoreError> {
        let version = sqlx::query_scalar(
            "UPDATE core.app_user
                SET scim_deleted_at = now(), is_active = false, password_hash = NULL,
                    login_id = 'deleted-' || gen_random_uuid()::text,
                    email = NULL, display_name = '削除済み', scim_version = scim_version + 1
              WHERE id = $1 AND scim_version = $2 AND scim_deleted_at IS NULL
              RETURNING scim_version",
        )
        .bind(current.id.0)
        .bind(current.version)
        .fetch_optional(&mut **tx)
        .await?;
        if version.is_none() {
            return Ok(None);
        }
        self.revoke_credentials(tx, current.id).await?;
        sqlx::query("DELETE FROM core.external_identity WHERE user_id = $1")
            .bind(current.id.0)
            .execute(&mut **tx)
            .await?;
        // 所属変更に伴いグループの ETag も更新。更新の競合は通常の版照合で止める。
        sqlx::query(
            "WITH detached AS (
                DELETE FROM core.external_group_member WHERE user_id = $1 RETURNING group_id
             )
             UPDATE core.external_group
                SET updated_at = now(), scim_version = scim_version + 1
              WHERE id IN (SELECT group_id FROM detached)",
        )
        .bind(current.id.0)
        .execute(&mut **tx)
        .await?;
        Ok(version)
    }

    /// グループ更新と削除の順序をユーザー行→グループ行にそろえる。
    pub async fn lock_directory_users(
        &self,
        tx: &mut Tx<'_>,
        members: &[UserId],
    ) -> Result<bool, StoreError> {
        let ids: Vec<_> = members.iter().map(|m| m.0).collect();
        let rows = sqlx::query(
            "SELECT id FROM core.app_user
              WHERE id = ANY($1) AND scim_deleted_at IS NULL
              ORDER BY id FOR SHARE",
        )
        .bind(&ids)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.len() == ids.len())
    }

    pub async fn page_scim_groups(
        &self,
        tx: &mut Tx<'_>,
        name: Option<&str>,
        offset: i64,
        count: i64,
    ) -> Result<(i64, Vec<ScimGroupRow>), StoreError> {
        let total = sqlx::query_scalar(
            "SELECT count(*) FROM core.external_group
            WHERE $1::text IS NULL OR lower(display_name) = lower($1)",
        )
        .bind(name)
        .fetch_one(&mut **tx)
        .await?;
        let rows = self.group_rows(tx, name, None, offset, Some(count)).await?;
        Ok((total, rows))
    }

    /// 全所属の再計算はページ上限を適用しない。
    pub async fn list_scim_groups(&self, tx: &mut Tx<'_>) -> Result<Vec<ScimGroupRow>, StoreError> {
        self.group_rows(tx, None, None, 0, None).await
    }

    pub async fn find_scim_group(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
    ) -> Result<Option<ScimGroupRow>, StoreError> {
        Ok(self.group_rows(tx, None, Some(id), 0, Some(1)).await?.pop())
    }

    async fn group_rows(
        &self,
        tx: &mut Tx<'_>,
        name: Option<&str>,
        id: Option<Uuid>,
        offset: i64,
        count: Option<i64>,
    ) -> Result<Vec<ScimGroupRow>, StoreError> {
        let groups = sqlx::query(
            "SELECT id, provider, external_id, display_name, role, scim_version
               FROM core.external_group WHERE ($1::text IS NULL OR lower(display_name) = lower($1))
                 AND ($2::uuid IS NULL OR id = $2)
              ORDER BY display_name, id LIMIT $3 OFFSET $4",
        )
        .bind(name)
        .bind(id)
        .bind(count)
        .bind(offset)
        .fetch_all(&mut **tx)
        .await?;
        let ids = groups
            .iter()
            .map(|g| g.get::<Uuid, _>("id"))
            .collect::<Vec<_>>();
        let mut members = std::collections::HashMap::<Uuid, Vec<ScimUserRow>>::new();
        if !ids.is_empty() {
            let rows = sqlx::query(
                "SELECT m.group_id, u.id, u.login_id, u.display_name, u.email, u.is_active, u.scim_version
                   FROM core.external_group_member m JOIN core.app_user u ON u.id = m.user_id
                  WHERE m.group_id = ANY($1) AND u.scim_deleted_at IS NULL ORDER BY m.group_id, u.login_id, u.id",
            ).bind(&ids).fetch_all(&mut **tx).await?;
            for row in rows {
                members
                    .entry(row.get("group_id"))
                    .or_default()
                    .push(user_row(&row));
            }
        }
        let mut result = Vec::with_capacity(groups.len());
        for group in groups {
            let id: Uuid = group.get("id");
            let role = Role::parse(group.get::<String, _>("role").as_str())
                .ok_or_else(|| StoreError::Pool("invalid stored directory role".into()))?;
            result.push(ScimGroupRow {
                version: group.get("scim_version"),
                id,
                provider: group.get("provider"),
                external_id: group.get("external_id"),
                display_name: group.get("display_name"),
                role,
                members: members.remove(&id).unwrap_or_default(),
            });
        }
        Ok(result)
    }

    pub async fn save_scim_group(
        &self,
        tx: &mut Tx<'_>,
        current: Option<&ScimGroupRow>,
        identity: (&str, &str),
        display_name: &str,
        role: Role,
        members: &[UserId],
    ) -> Result<Option<Uuid>, StoreError> {
        let (provider, external_id) = identity;
        let id: Option<Uuid> =
            match current {
                Some(group) => {
                    sqlx::query_scalar(
                        "UPDATE core.external_group SET display_name = $3, role = $4,
                    updated_at = now(), scim_version = scim_version + 1
                  WHERE id = $1 AND scim_version = $2 AND external_id = $5
                  RETURNING id",
                    )
                    .bind(group.id)
                    .bind(group.version)
                    .bind(display_name)
                    .bind(role.as_str())
                    .bind(external_id)
                    .fetch_optional(&mut **tx)
                    .await?
                }
                None => sqlx::query_scalar(
                    "INSERT INTO core.external_group (provider, external_id, display_name, role)
                 SELECT $4, $1, $2, $3 WHERE NOT EXISTS (
                     SELECT 1 FROM core.external_group WHERE external_id = $1
                 )
                 ON CONFLICT (provider, external_id) DO NOTHING RETURNING id",
                )
                .bind(external_id)
                .bind(display_name)
                .bind(role.as_str())
                .bind(provider)
                .fetch_optional(&mut **tx)
                .await?,
            };
        let Some(id) = id else {
            return Ok(None);
        };

        let ids: Vec<_> = members.iter().map(|member| member.0).collect();
        sqlx::query("DELETE FROM core.external_group_member WHERE group_id = $1 AND NOT (user_id = ANY($2))")
            .bind(id).bind(&ids).execute(&mut **tx).await?;
        sqlx::query(
            "INSERT INTO core.external_group_member (group_id, user_id)
             SELECT $1, member FROM unnest($2::uuid[]) AS m(member) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(&ids)
        .execute(&mut **tx)
        .await?;
        Ok(Some(id))
    }

    pub async fn delete_scim_group(
        &self,
        tx: &mut Tx<'_>,
        current: &ScimGroupRow,
    ) -> Result<bool, StoreError> {
        let result =
            sqlx::query("DELETE FROM core.external_group WHERE id = $1 AND scim_version = $2")
                .bind(current.id)
                .bind(current.version)
                .execute(&mut **tx)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    /// 検証済み issuer と不変のグループ ID の組で照合。明示的な SCIM 所属は別に評価する。
    pub async fn group_roles(
        &self,
        tx: &mut Tx<'_>,
        provider: &str,
        groups: &[String],
        user: UserId,
    ) -> Result<Vec<Role>, StoreError> {
        let rows = sqlx::query(
            "SELECT g.role FROM core.external_group g
              WHERE (g.external_id = ANY($2) AND g.provider = $1)
                 OR EXISTS (SELECT 1 FROM core.external_group_member m
                             WHERE m.group_id = g.id AND m.user_id = $3)",
        )
        .bind(provider)
        .bind(groups)
        .bind(user.0)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| Role::parse(row.get::<String, _>("role").as_str()))
            .collect())
    }

    pub async fn first_project_id(&self, tx: &mut Tx<'_>) -> Result<Option<ProjectId>, StoreError> {
        let id: Option<Uuid> = sqlx::query_scalar("SELECT core.first_project()")
            .fetch_one(&mut **tx)
            .await?;
        Ok(id.map(ProjectId))
    }

    /// グループ同期と手動変更はプロジェクト単位で直列化する。
    /// 対象行をロックした後に所属・有効な管理者を再確認する。
    pub async fn lock_role_changes(
        &self,
        tx: &mut Tx<'_>,
        project: ProjectId,
    ) -> Result<(), StoreError> {
        sqlx::query("SELECT set_config('app.project_id', $1, true)")
            .bind(project.0.to_string())
            .execute(&mut **tx)
            .await?;
        sqlx::query("SELECT id FROM core.project WHERE id = $1 AND deleted_at IS NULL FOR UPDATE")
            .bind(project.0)
            .fetch_one(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn upsert_member_role(
        &self,
        tx: &mut Tx<'_>,
        project: ProjectId,
        user: UserId,
        role: Role,
        source: &str,
    ) -> Result<bool, StoreError> {
        sqlx::query("SELECT set_config('app.project_id', $1, true)")
            .bind(project.0.to_string())
            .execute(&mut **tx)
            .await?;
        let changed = sqlx::query(
            "INSERT INTO core.project_member (project_id, user_id, role, role_source)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (project_id, user_id)
             DO UPDATE SET role = EXCLUDED.role,
                           role_source = EXCLUDED.role_source
             WHERE EXCLUDED.role_source = 'MANUAL'
                OR (project_member.role_source = 'SCIM' AND project_member.role <> 'OWNER'
                    AND project_member.role <> EXCLUDED.role)",
        )
        .bind(project.0)
        .bind(user.0)
        .bind(role.as_str())
        .bind(source)
        .execute(&mut **tx)
        .await?;
        Ok(changed.rows_affected() > 0)
    }

    pub async fn scim_sourced_members(
        &self,
        tx: &mut Tx<'_>,
        project: ProjectId,
    ) -> Result<Vec<(UserId, Role)>, StoreError> {
        sqlx::query("SELECT set_config('app.project_id', $1, true)")
            .bind(project.0.to_string())
            .execute(&mut **tx)
            .await?;
        let rows = sqlx::query(
            "SELECT user_id, role FROM core.project_member
              WHERE project_id = $1 AND role_source = 'SCIM'
                AND EXISTS (SELECT 1 FROM core.app_user u WHERE u.id = user_id AND u.scim_deleted_at IS NULL)",
        )
        .bind(project.0)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let role = Role::parse(row.get::<String, _>("role").as_str())?;
                Some((UserId(row.get("user_id")), role))
            })
            .collect())
    }

    pub async fn list_members(
        &self,
        tx: &mut Tx<'_>,
        project: ProjectId,
    ) -> Result<Vec<MemberRow>, StoreError> {
        sqlx::query("SELECT set_config('app.project_id', $1, true)")
            .bind(project.0.to_string())
            .execute(&mut **tx)
            .await?;
        let rows = sqlx::query(
            "SELECT u.id, u.login_id, u.display_name, u.email, u.is_active, m.role, m.role_source
               FROM core.project_member m
               JOIN core.app_user u ON u.id = m.user_id
              WHERE m.project_id = $1 AND u.scim_deleted_at IS NULL
              ORDER BY u.login_id",
        )
        .bind(project.0)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let role = Role::parse(row.get::<String, _>("role").as_str())?;
                Some(MemberRow {
                    role_source: row.get("role_source"),
                    user_id: UserId(row.get("id")),
                    login_id: row.get("login_id"),
                    display_name: row.get("display_name"),
                    email: row.get("email"),
                    is_active: row.get("is_active"),
                    role,
                })
            })
            .collect())
    }
}
