//! PG アクセス全般。マイグレーション、Outbox、ジョブキュー。
//!
//! 境界（`02-アーキテクチャ` §3）：`store` は **モジュール横断の業務判断を持たない**。
//! ここに置けるのは SQL と、その結果を領域型へ移す変換だけ。
//!
//! テナント分離は RLS で強制する。アプリはトランザクション開始時に
//! `SET LOCAL app.project_id` を設定する（`detail/05` §5.1）。設定を忘れると
//! **0 行になる**（エラーにならない）。そのため `begin_scoped` 以外で
//! 業務クエリを書かない。

pub mod audit;
pub mod auth;
pub mod document;
pub mod graph;
pub mod job;
pub mod knowledge;
pub mod pool;
pub mod scim;

pub use audit::{AuditDraft, AuditRow};
pub use auth::{MembershipRow, NewSession, SessionIdentity, SessionRow, TokenRow, UserRow};
pub use document::{
    DocumentFilter, DocumentListRow, DocumentRow, NewDocument, NewRevision, RevisionRow,
};
pub use graph::{
    GraphEdgeRow, GraphEntityRow, GraphNeighborRow, GraphPathRow, GraphSubgraph,
    NewProjectionDrift, OntologyEntityTypeDraft, OntologyRelationTypeDraft, OntologyRow,
    OntologyVersionRow, OutboxEvent,
};
pub use job::{CancelOutcome, EnqueuedJob, JobCompletion, JobEvent, JobRow, NewJob};
pub use knowledge::{
    ChunkDraft, ChunkListRow, ChunkRelationDraft, ChunkRelationQuery, ChunkRow, EvidenceDraft,
    EvidenceRow, IndexBuildRow, NodeDraft, RetrievalLogDraft, RetrievalRunDraft, RetrievalRunRow,
    RetrievalStageDraft, SearchFilter, SearchHit, TreeNodeRow,
};
pub use pool::{commit, Store, StoreError, Tx};
pub use scim::{MemberRow, ScimGroupRow, ScimUserRow};
