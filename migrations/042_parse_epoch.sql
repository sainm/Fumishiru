-- 同じ未解析版を再度保留に戻しても、取下げ前に待機していたジョブを実行しない。
ALTER TABLE corpus.document_revision ADD COLUMN parse_epoch bigint NOT NULL DEFAULT 0;
ALTER TABLE corpus.parse_run ADD COLUMN parse_epoch bigint NOT NULL DEFAULT 0;
