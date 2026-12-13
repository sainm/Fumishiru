-- SCIM の一時停止 (active=false) と削除を区別する。
-- 既存の停止レコードは再有効化可能なままとし、削除と推測しない。
ALTER TABLE core.app_user
    ADD COLUMN scim_deleted_at timestamptz,
    ADD CONSTRAINT app_user_deleted_is_inactive
        CHECK (scim_deleted_at IS NULL OR (NOT is_active AND password_hash IS NULL));
