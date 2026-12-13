use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphEntity {
    pub id: Uuid,
    pub entity_type: String,
    pub name: String,
    pub qualified_name: Option<String>,
    pub revision: String,
    pub resolution: String,
    pub properties: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphEdge {
    pub src_id: Uuid,
    pub dst_id: Uuid,
    pub rel_type: String,
    pub resolution: String,
    pub confidence: f32,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphEntitySearchResponse {
    pub items: Vec<GraphEntity>,
    /// 同じ検索条件で次のページを取得する。末尾なら null。
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphNeighbor {
    pub entity: GraphEntity,
    pub relation: String,
    pub direction: String,
    pub confidence: f32,
    pub revision: String,
    pub depth: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphNeighborsResponse {
    pub items: Vec<GraphNeighbor>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphSubgraphResponse {
    pub root_id: Uuid,
    pub has_more: bool,
    pub nodes: Vec<GraphEntity>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphPathResponse {
    pub nodes: Vec<GraphEntity>,
    pub relations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TraceabilityResponse {
    pub entity: GraphEntity,
    pub ancestors: Vec<GraphEntity>,
    pub descendants: Vec<GraphEntity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OntologyEntityType {
    pub name: String,
    pub display_name_ja: String,
    pub parent_type: Option<String>,
    pub is_abstract: bool,
    pub properties_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OntologyRelationType {
    pub name: String,
    pub display_name_ja: String,
    pub source_types: Vec<String>,
    pub target_types: Vec<String>,
    pub cardinality: String,
    pub is_transitive: bool,
    /// 旧クライアントが省略した場合は、既存の定義を保持する。
    #[serde(default)]
    pub properties_schema: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OntologyResponse {
    /// 編集中は新しい応答ごとにこの値を保持し、更新・公開・破棄の If-Match にそのまま送る。
    #[serde(default)]
    pub draft_etag: Option<String>,
    /// 版の ID。DRAFT を編集するときに使う（公開版では従来どおり未設定でもよい）。
    #[serde(default)]
    pub id: Option<Uuid>,
    /// この草稿を複製した元の版。初版や公開版では未設定。
    #[serde(default)]
    pub based_on: Option<Uuid>,
    pub version: String,
    pub status: String,
    pub published_at: Option<DateTime<Utc>>,
    pub entity_types: Vec<OntologyEntityType>,
    pub relation_types: Vec<OntologyRelationType>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum GraphProjectionMode {
    /// PostgreSQL のみ。新しい投影イベントは作成しない。
    Off,
    /// 一時停止。イベントは保持するが Neo4j に接続しない。
    Paused,
    /// Neo4j を利用。未投影期間があれば全再構築後に差分投影を再開する。
    Live,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphStatsResponse {
    pub projection_mode: GraphProjectionMode,
    pub rebuild_required: bool,
    pub pg_nodes: i64,
    pub pg_relationships: i64,
    /// Neo4j に接続できないときは `null`。**0 と混同しない**（0 は「実在する 0 件」）。
    pub neo4j_nodes: Option<i64>,
    pub neo4j_relationships: Option<i64>,
    /// Neo4j 側が読めないときは `null`。1.0 を返すと「100% 漂流」の誤報になる。
    pub drift_rate: Option<f64>,
    pub last_event_seq: i64,
    pub ontology_version: String,
    pub pending_events: i64,
    pub last_drift_checked_at: Option<DateTime<Utc>>,
    pub last_drift_rate: Option<f64>,
    pub drift_degraded: bool,
    pub last_build: Option<GraphBuildView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OntologyVersionSummary {
    pub id: Uuid,
    pub version: String,
    pub status: String,
    pub published_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OntologyVersionListResponse {
    pub items: Vec<OntologyVersionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CreateOntologyDraftRequest {
    /// 複製元の版 ID（DEPRECATED も可）。省略すると現在の公開版。
    #[serde(default)]
    pub base_version_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PublishOntologyRequest {
    /// 新しく公開する版の名前。草稿では空欄時に草稿名を使う。
    pub version: String,
    /// `true` なら編集中の DRAFT をそのまま公開する（型編集の成果を反映）。
    /// 既定は従来どおり「現在の公開版を複製して新しい版を作る」。
    #[serde(default)]
    pub draft: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PublishOntologyResponse {
    pub version: String,
    pub status: String,
    pub entity_types: i64,
    pub relation_types: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphBuildView {
    pub build_id: Uuid,
    pub status: String,
    pub shadow_label: String,
    pub entities_written: i64,
    pub relationships_written: i64,
    pub drift_rate: Option<f64>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphDriftView {
    pub checked_at: DateTime<Utc>,
    pub pg_nodes: i64,
    pub pg_relationships: i64,
    pub neo4j_nodes: i64,
    pub neo4j_relationships: i64,
    pub drift_rate: f64,
    pub degraded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphRebuildResponse {
    pub entities: i64,
    pub relationships: i64,
    pub build_id: Uuid,
    pub status: String,
    pub drift_rate: f64,
    pub previous_entities: i64,
    pub previous_relationships: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GraphRebuildAbortResponse {
    pub build_id: Option<Uuid>,
    pub status: String,
    pub shadow_deleted: bool,
}

#[derive(Debug, Clone, Default, Deserialize, utoipa::ToSchema)]
pub struct GraphEntityQuery {
    pub q: Option<String>,
    pub entity_type: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct GraphNeighborsQuery {
    pub rel_types: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct GraphTraceabilityQuery {
    pub depth: Option<i32>,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct GraphSubgraphQuery {
    pub root: Uuid,
    pub depth: Option<i32>,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct GraphPathQuery {
    pub src: Uuid,
    pub dst: Uuid,
    pub max_depth: Option<i32>,
}
