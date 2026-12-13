use std::time::Duration;

use contracts::GraphProjectionMode;
use domain::{ProjectId, UserId};
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::{Postgres, Transaction};

/// トランザクション。`app.project_id` を設定済みのものだけを外へ渡す。
pub type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("使用できるローカル埋め込みモデルがありません。索引設定を確認してください")]
    EmbeddingUnavailable,

    #[error("job claim lost (job {job_id}, attempt {attempt})")]
    JobClaimLost { job_id: uuid::Uuid, attempt: i16 },

    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),

    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("接続プールの取得に失敗: {0}")]
    Pool(String),
}

/// 接続プールの薄いラッパ。
///
/// 直接 `PgPool` を配らないのは、`SET LOCAL app.project_id` を
/// 迂回したクエリを書けなくするため。`pool()` は用意しない。
#[derive(Clone)]
pub struct Store {
    pool: PgPool,
    projection_mode: GraphProjectionMode,
}

fn projection_setting(
    mode: Option<&str>,
    disabled: bool,
    configured: bool,
) -> Result<GraphProjectionMode, StoreError> {
    // Legacy NEO4J_DISABLED=1 meant "pause". Never discard pending work by
    // inferring permanent opt-out from a missing password or transient outage.
    match mode {
        Some("off") => Ok(GraphProjectionMode::Off),
        Some("paused") => Ok(GraphProjectionMode::Paused),
        Some("live") if disabled || !configured => Err(StoreError::Pool(
            "GRAPH_PROJECTION_MODE=live requires NEO4J_PASSWORD and NEO4J_DISABLED != 1".into(),
        )),
        Some("live") => Ok(GraphProjectionMode::Live),
        None if disabled || !configured => Ok(GraphProjectionMode::Paused),
        None => Ok(GraphProjectionMode::Live),
        _ => Err(StoreError::Pool(
            "GRAPH_PROJECTION_MODE must be off, paused or live".into(),
        )),
    }
}

fn configured_projection_mode() -> Result<GraphProjectionMode, StoreError> {
    projection_setting(
        std::env::var("GRAPH_PROJECTION_MODE").ok().as_deref(),
        std::env::var("NEO4J_DISABLED").ok().as_deref() == Some("1"),
        std::env::var_os("NEO4J_PASSWORD").is_some_and(|v| !v.is_empty()),
    )
}

impl Store {
    pub fn projection_mode(&self) -> GraphProjectionMode {
        self.projection_mode
    }

    /// Explicitly configured per store so tests and processes share no mutable
    /// global mode. Both the API and worker normally use the startup setting.
    pub fn with_projection_mode(mut self, mode: GraphProjectionMode) -> Self {
        self.projection_mode = mode;
        self
    }

    /// `DATABASE_URL` から接続する。起動時は DB が落ちていてもよい
    /// （`/healthz` を 200 で返し、`/readyz` で 503 にする）。
    pub async fn connect(database_url: &str) -> Result<Self, StoreError> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .acquire_timeout(Duration::from_secs(5))
            .connect(database_url)
            .await?;
        Ok(Self {
            pool,
            projection_mode: configured_projection_mode()?,
        })
    }

    /// 接続を確立せずにプールを作る。`connect_lazy` は起動を DB に依存させない。
    pub fn connect_lazy(database_url: &str) -> Result<Self, StoreError> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy(database_url)
            .map_err(|e| StoreError::Pool(e.to_string()))?;
        Ok(Self {
            pool,
            projection_mode: configured_projection_mode()?,
        })
    }

    /// 実際の接続ロールと現行 KB スキーマの両方を要求する。
    async fn check_runtime(&self, expected: &str) -> Result<(), StoreError> {
        let (role, ready): (String, bool) = sqlx::query_as(include_str!("readiness.sql"))
            .fetch_one(&self.pool)
            .await?;
        if role != expected || !ready {
            return Err(StoreError::Pool(format!(
                "PG16 / KB schema / permissions not ready for {expected}"
            )));
        }
        Ok(())
    }

    pub async fn ping(&self) -> Result<(), StoreError> {
        self.check_runtime("systivra_app").await
    }

    pub async fn check_scheduler(&self) -> Result<(), StoreError> {
        self.check_runtime("systivra_scheduler").await
    }

    /// マイグレーションを適用する。起動時ではなく `fumishiru-migrate` から呼ぶ。
    pub async fn migrate(&self, dir: &str) -> Result<(), StoreError> {
        let migrator = sqlx::migrate::Migrator::new(std::path::Path::new(dir)).await?;
        migrator.run(&self.pool).await?;
        Ok(())
    }

    /// テナントスコープを設定したトランザクションを開く。
    ///
    /// 第 2 引数はサーバー側コンテキストから取る。**リクエスト本文の
    /// `project_id` を渡してはならない**（`detail/04` §4.2）。
    pub async fn begin_scoped(&self, project: ProjectId) -> Result<Tx<'_>, StoreError> {
        let mut tx = self.pool.begin().await?;
        self.scope_worker_transaction(&mut tx, project).await?;
        Ok(tx)
    }

    /// Use a single publication snapshot across retrieval stages, including
    /// model selection, lexical hits, vector hits, evidence and graph. The
    /// transaction also records the retrieval trace; it is not READ ONLY.
    pub async fn begin_retrieval_snapshot(&self, project: ProjectId) -> Result<Tx<'_>, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
        self.scope_worker_transaction(&mut tx, project).await?;
        Ok(tx)
    }

    /// Narrow a scheduler transaction to one project after taking a queue row lock.
    /// Used to finish cross-project recovery under the same domain RLS as ingestion.
    pub async fn scope_worker_transaction(
        &self,
        tx: &mut Tx<'_>,
        project: ProjectId,
    ) -> Result<(), StoreError> {
        sqlx::query("SELECT set_config('app.project_id', $1, true)")
            .bind(project.to_string())
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// ユーザーと（任意で）プロジェクトを設定したトランザクション。
    ///
    /// ログイン経路と「自分の所属一覧」は、プロジェクトが決まる前に走る。
    /// そのため `app.user_id` だけで読める経路が要る（`003_authz.sql`）。
    pub async fn begin_as(
        &self,
        user: UserId,
        project: Option<ProjectId>,
    ) -> Result<Tx<'_>, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('app.user_id', $1, true)")
            .bind(user.to_string())
            .execute(&mut *tx)
            .await?;
        if let Some(p) = project {
            sqlx::query("SELECT set_config('app.project_id', $1, true)")
                .bind(p.to_string())
                .execute(&mut *tx)
                .await?;
        }
        Ok(tx)
    }

    /// スコープを設定しないトランザクション。
    ///
    /// 使ってよいのは「プロジェクトに属さない表」だけ（`core.workspace`、
    /// `core.app_user`、ログイン経路）。業務表には使わない。
    pub async fn begin_unscoped(&self) -> Result<Tx<'_>, StoreError> {
        Ok(self.pool.begin().await?)
    }
}

/// 読み取りトランザクションを閉じる。
///
/// `Transaction::commit` は `sqlx::Error` を返す。`app` は sqlx に依存しないので、
/// ここで `StoreError` に包んでから渡す。
pub async fn commit(tx: Tx<'_>) -> Result<(), StoreError> {
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_mode_never_drops_a_backlog_on_missing_credentials() {
        use GraphProjectionMode::{Live, Off, Paused};
        for (setting, disabled, credentials, expected) in [
            (Some("off"), true, false, Off),
            (Some("off"), false, true, Off),
            (Some("paused"), false, true, Paused),
            (Some("live"), false, true, Live),
            (None, false, false, Paused),
            (None, true, true, Paused),
            (None, false, true, Live),
        ] {
            assert_eq!(
                projection_setting(setting, disabled, credentials).unwrap(),
                expected
            );
        }
        assert!(projection_setting(Some("live"), true, true).is_err());
        assert!(projection_setting(Some("live"), false, false).is_err());
        assert!(projection_setting(Some("invalid"), false, true).is_err());
    }
}
