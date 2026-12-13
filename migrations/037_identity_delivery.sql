-- SIEM delivery receipts, separate from the append-only monthly audit log.
-- The key matches a specific destination and the complete event key. Do not
-- constrain partition retirement with a foreign key back to core.audit_log.
CREATE TABLE core.audit_delivery_receipt (
    sink_key text NOT NULL CHECK (length(sink_key) = 64),
    audit_id bigint NOT NULL,
    occurred_at timestamptz NOT NULL,
    delivered_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (sink_key, audit_id, occurred_at)
);
