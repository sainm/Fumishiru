#![forbid(unsafe_code)]

pub mod auth;
pub mod document;
pub mod error;
pub mod explorer;
pub mod graph;
pub mod health;
pub mod index_build;
pub mod job;
pub mod knowledge;
pub mod parse;
pub mod retrieval;
pub mod scim;

pub use auth::{AuthAudit, AuthError, Authenticated, Credential};
pub use error::AppError;
pub use health::Readiness;
pub fn is_lost_job_claim(error: &AppError) -> bool {
    matches!(
        error,
        AppError::Store(store::StoreError::JobClaimLost { .. })
    )
}

pub use parse::{ParsePage, ParseTarget};
pub use store::commit as commit_tx;
pub use store::{
    AuditDraft, ChunkDraft, DocumentFilter, EvidenceDraft, JobEvent, JobRow, MemberRow,
    NewDocument, NewJob, NewRevision, NodeDraft, RevisionRow, ScimGroupRow, ScimUserRow,
    SearchFilter, SessionIdentity, SessionRow,
};

use std::path::{Path, PathBuf};

use contracts::ErrorCode;
use domain::{ProjectId, Role, UserId};
use store::Store;

pub const MAX_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;
pub const DEFAULT_UPLOAD_TTL_SECONDS: i64 = 900;

// The old environment names remain aliases for in-place upgrades.
pub(crate) fn branded_path(primary: &str, legacy: &str) -> Option<PathBuf> {
    [primary, legacy]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|path| !path.is_empty())
        .map(PathBuf::from)
}

#[derive(Clone)]
pub struct App {
    store: Store,
    data_dir: PathBuf,
}

impl App {
    pub fn new(store: Store) -> Self {
        let data_dir = branded_path("FUMISHIRU_DATA_DIR", "SYSTIVRA_DATA_DIR")
            .unwrap_or_else(|| PathBuf::from("data"));
        Self { store, data_dir }
    }

    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = dir.into();
        self
    }

    pub fn from_database_url(url: &str) -> Result<Self, store::StoreError> {
        Ok(Self::new(Store::connect_lazy(url)?))
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub async fn readiness(&self) -> Readiness {
        Readiness::check(&self.store).await
    }

    pub async fn project_for(
        &self,
        user: UserId,
        kind: &str,
        id: uuid::Uuid,
    ) -> Result<ProjectId, AppError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.store().project_of(&mut tx, kind, id).await?;
        store::commit(tx).await?;
        let Some(project) = project else {
            return Err(AppError::NotFound(ErrorCode::NotFound));
        };
        let project = ProjectId(project);
        match self.role_in(user, project).await? {
            Some(_) => Ok(project),
            None => Err(AppError::NotFound(ErrorCode::NotFound)),
        }
    }

    pub async fn scope_for_resource(
        &self,
        user: UserId,
        kind: &str,
        id: uuid::Uuid,
    ) -> Result<(ProjectId, Role), AppError> {
        let project = self.project_for(user, kind, id).await?;
        let role = self
            .role_in(user, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        Ok((project, role))
    }
}
