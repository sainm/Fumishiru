-- 完全性照合と移行の後、API/worker 起動の前に所有者が実行する。
-- 保存期限は常に 0。復旧時に旧監査を消してはならない。
\set ON_ERROR_STOP on
BEGIN;
SELECT core.maintain_audit_partitions(0, 12);
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT FROM pg_partition_tree('core.audit_log'::regclass)
        WHERE isleaf AND relid = to_regclass('core.audit_log_' || to_char(now(), 'YYYYMM'))
    ) THEN
        RAISE EXCEPTION 'Current audit partition unavailable';
    END IF;
END
$$;
COMMIT;
