use std::collections::HashSet;

use chrono::{DateTime, Utc};
use contracts::GraphProjectionMode;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::knowledge::NodeDraft;

#[derive(Debug, Clone)]
pub struct NewProjectionDrift {
    pub project_id: Uuid,
    pub pg_nodes: i64,
    pub pg_relationships: i64,
    pub neo4j_nodes: i64,
    pub neo4j_relationships: i64,
    pub drift_rate: f64,
    pub degraded: bool,
}
use crate::pool::{Store, StoreError, Tx};

#[derive(Debug, Clone)]
pub struct OutboxEvent {
    pub apply_now: bool,
    pub event_id: Uuid,
    pub seq: i64,
    pub event_type: String,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct GraphEntityRow {
    pub id: Uuid,
    pub entity_type: String,
    pub natural_key: String,
    pub name: String,
    pub qualified_name: Option<String>,
    pub revision: String,
    pub resolution: String,
    pub properties: Value,
    pub projection_seq: i64,
}

#[derive(Debug, Clone)]
pub struct GraphNeighborRow {
    pub entity: GraphEntityRow,
    pub direction: String,
    pub rel_type: String,
    pub confidence: f32,
    pub edge_revision: String,
    pub depth: i32,
}

#[derive(Debug, Clone)]
pub struct GraphEdgeRow {
    pub id: Uuid,
    pub src_id: Uuid,
    pub dst_id: Uuid,
    pub rel_type: String,
    pub resolution: String,
    pub confidence: f32,
    pub revision: String,
    pub projection_seq: i64,
}

#[derive(Debug, Clone, Default)]
pub struct GraphSubgraph {
    pub has_more: bool,
    pub nodes: Vec<GraphEntityRow>,
    pub edges: Vec<GraphEdgeRow>,
}

#[derive(Debug, Clone)]
pub struct GraphPathRow {
    pub nodes: Vec<GraphEntityRow>,
    pub rel_types: Vec<String>,
}

impl Store {
    pub async fn graph_entities_by_natural_keys(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        kinds: &[String],
        natural_keys: &[String],
    ) -> Result<Vec<GraphEntityRow>, StoreError> {
        if natural_keys.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT e.id, e.entity_type, e.natural_key, e.name, e.qualified_name,
                    e.revision, e.resolution, e.properties, e.projection_seq
               FROM graph_meta.kb_entity e
              WHERE e.project_id = $1 AND e.deleted_at IS NULL
                AND e.entity_type = ANY($2::text[]) AND e.natural_key = ANY($3::text[])
              ORDER BY e.entity_type, e.natural_key, e.id",
        )
        .bind(project_id)
        .bind(kinds)
        .bind(natural_keys)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.iter().map(entity_row).collect())
    }

    /// 差分投影・再構築で共通。Neo4j の書込と PG の確定まで同じ tx で保持する。
    pub async fn try_projection_lock(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1::uuid::text, 64320))",
        )
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?)
    }

    /// A single monotonic row, never an outbox message per skipped edge.
    /// The change is atomic with publication, supersession or deletion.
    async fn mark_projection_gap(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO graph_meta.projection_state AS s(project_id, unprojected_generation)
             VALUES ($1, 1)
             ON CONFLICT (project_id) DO UPDATE
                SET unprojected_generation=s.unprojected_generation+1, updated_at=now()",
        )
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Some(generation) means incremental projection is fenced until a
    /// verified rebuild of this exact PostgreSQL generation has switched.
    pub async fn projection_gap(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Option<i64>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT unprojected_generation FROM graph_meta.projection_state
              WHERE project_id=$1 AND unprojected_generation>rebuilt_generation",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?)
    }

    pub async fn acknowledge_projection_rebuild(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        build_id: Uuid,
        generation: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE graph_meta.projection_state SET rebuilt_generation=$3, updated_at=now()
              WHERE project_id=$1 AND unprojected_generation=$3
                AND EXISTS (SELECT 1 FROM graph_meta.projection_build
                             WHERE project_id=$1 AND build_id=$2 AND status='SWITCHED' AND drift_rate=0)",
        ).bind(project_id).bind(build_id).bind(generation).execute(&mut **tx).await?;
        Ok(result.rows_affected() == 1)
    }

    /// Walk past offline projects in pages. Read each rebuild fence under its
    /// existing project RLS; the scheduler gets no new cross-project grants.
    async fn lock_next_projection(&self, tx: &mut Tx<'_>) -> Result<bool, StoreError> {
        let origin: Uuid = sqlx::query_scalar("SELECT core.current_project()")
            .fetch_one(&mut **tx)
            .await?;
        let mut cursor = 0_i64;
        loop {
            let projects: Vec<(String, i64)> = sqlx::query_as(
                "SELECT payload->>'project_id', min(seq) FROM core.outbox_event
                  WHERE published_at IS NULL AND NOT dead_letter
                    AND graph_meta.is_kb_event(event_type, payload)
                    AND payload->>'project_id' IS NOT NULL
                    AND (core.current_project()='00000000-0000-0000-0000-000000000000'::uuid
                         OR payload->>'project_id'=core.current_project()::text)
                  GROUP BY payload->>'project_id'
                 HAVING min(seq)>$1 AND (max(locked_until) IS NULL OR max(locked_until)<now())
                  ORDER BY min(seq) LIMIT 64",
            )
            .bind(cursor)
            .fetch_all(&mut **tx)
            .await?;
            let full_page = projects.len() == 64;
            for (project, seq) in projects {
                cursor = seq;
                let Ok(id) = project.parse::<Uuid>() else {
                    continue;
                };
                self.scope_worker_transaction(tx, domain::ProjectId(id))
                    .await?;
                if self.projection_gap(tx, id).await?.is_none()
                    && self.try_projection_lock(tx, id).await?
                {
                    return Ok(true);
                }
                self.scope_worker_transaction(tx, domain::ProjectId(origin))
                    .await?;
            }
            if !full_page {
                return Ok(false);
            }
        }
    }

    pub async fn claim_graph_events(
        &self,
        tx: &mut Tx<'_>,
        worker_id: &str,
        limit: i64,
    ) -> Result<Vec<OutboxEvent>, StoreError> {
        if self.projection_mode() != GraphProjectionMode::Live
            || !self.lock_next_projection(tx).await?
        {
            return Ok(Vec::new());
        }
        // 同一 SQL のスナップショットで正本と突合。A→B→A の旧 A 無効化、
        // 既に無効な B の登録、遅延した旧世代の再配信は適用せず受領だけ行う。
        let rows = sqlx::query(
                "WITH claimed AS (
                    UPDATE core.outbox_event o
                       SET locked_by=$1, locked_until=now()+interval '5 minutes'
                     WHERE o.event_id IN (
                         SELECT event_id FROM core.outbox_event
                          WHERE published_at IS NULL AND NOT dead_letter
                            AND graph_meta.is_kb_event(event_type,payload)
                            AND payload->>'project_id'=core.current_project()::text
                            AND NOT EXISTS (SELECT 1 FROM graph_meta.projection_state
                                WHERE project_id=core.current_project()
                                  AND unprojected_generation>rebuilt_generation)
                            AND (locked_until IS NULL OR locked_until<now())
                          ORDER BY seq LIMIT $2 FOR UPDATE SKIP LOCKED)
                     RETURNING o.event_id,o.seq,o.event_type,o.payload,o.aggregate_id)
                 SELECT c.*, CASE c.event_type
                   WHEN 'DocumentNodeUpserted' THEN EXISTS (
                      SELECT 1 FROM graph_meta.kb_entity e
                       WHERE e.project_id=core.current_project() AND e.id=c.aggregate_id
                         AND e.revision=c.payload->>'revision' AND e.projection_seq::text=c.payload->>'seq')
                   WHEN 'RelationshipUpserted' THEN EXISTS (
                      SELECT 1 FROM graph_meta.kb_relationship r
                       WHERE r.project_id=core.current_project() AND r.id=c.aggregate_id
                         AND r.revision=c.payload->>'revision' AND r.projection_seq::text=c.payload->>'seq')
                   WHEN 'ProjectionTombstone' THEN NOT EXISTS (
                      SELECT 1 FROM graph_meta.kb_entity e
                       WHERE e.project_id=core.current_project() AND e.id=c.aggregate_id)
                   WHEN 'DocumentRevisionSuperseded' THEN NOT EXISTS (
                      SELECT 1 FROM graph_meta.kb_entity e
                       WHERE e.project_id=core.current_project() AND e.revision=c.payload->>'old_revision')
                   ELSE true END AS apply_now
                 FROM claimed c ORDER BY c.seq"
            ).bind(worker_id).bind(limit).fetch_all(&mut **tx).await?;
        Ok(rows
            .iter()
            .map(|row| OutboxEvent {
                event_id: row.get("event_id"),
                seq: row.get("seq"),
                event_type: row.get("event_type"),
                payload: row.get("payload"),
                apply_now: row.get("apply_now"),
            })
            .collect())
    }

    pub async fn mark_event_published(
        &self,
        tx: &mut Tx<'_>,
        event_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE core.outbox_event
                SET published_at = now(), locked_by = NULL, locked_until = NULL
              WHERE event_id = $1 AND published_at IS NULL",
        )
        .bind(event_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn fail_event(
        &self,
        tx: &mut Tx<'_>,
        event_id: Uuid,
        error: &Value,
    ) -> Result<bool, StoreError> {
        let row = sqlx::query(
            "UPDATE core.outbox_event
                SET attempts = attempts + 1,
                    last_error = $2,
                    dead_letter = (attempts + 1 >= 3),
                    locked_by = NULL,
                    locked_until = NULL
              WHERE event_id = $1
              RETURNING attempts, dead_letter",
        )
        .bind(event_id)
        .bind(error)
        .fetch_one(&mut **tx)
        .await?;
        let dead: bool = row.get("dead_letter");
        if dead {
            let attempts: i16 = row.get("attempts");
            sqlx::query(
                "INSERT INTO core.outbox_dead_letter (event_id, attempts, error)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (event_id) DO NOTHING",
            )
            .bind(event_id)
            .bind(attempts)
            .bind(error)
            .execute(&mut **tx)
            .await?;
        }
        Ok(dead)
    }

    pub async fn update_projection_state(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        seq: i64,
        event_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO graph_meta.projection_state
               (project_id, last_event_seq, last_event_id, updated_at)
             VALUES ($1, $2, $3, now())
             ON CONFLICT (project_id)
             DO UPDATE SET last_event_seq = EXCLUDED.last_event_seq,
                           last_event_id = EXCLUDED.last_event_id,
                           updated_at = now()
                     WHERE graph_meta.projection_state.last_event_seq <= EXCLUDED.last_event_seq",
        )
        .bind(project_id)
        .bind(seq)
        .bind(event_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn sync_document_nodes(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        document_id: Uuid,
        revision_id: Uuid,
        nodes: &[NodeDraft],
    ) -> Result<usize, StoreError> {
        let mut known: HashSet<Uuid> = HashSet::new();
        let mut synced = 0usize;
        let queue = self.projection_mode() != GraphProjectionMode::Off;
        let ontology_version = self.published_ontology_version(tx).await?;
        let title: String = sqlx::query_scalar(
            "SELECT title FROM corpus.document WHERE project_id = $1 AND id = $2",
        )
        .bind(project_id)
        .bind(document_id)
        .fetch_one(&mut **tx)
        .await?;

        for node in nodes {
            let Some(entity_type) = entity_type_for(&node.node_type) else {
                continue;
            };
            let natural_key = node.id.to_string();
            let name = node_name(node, &title);
            let properties = json!({
                "document_id": document_id,
                "revision_id": revision_id,
                "node_type": node.node_type,
                "locator": node.locator,
            });
            let revision = revision_id.to_string();
            let seq: i64 = sqlx::query(
                "INSERT INTO graph_meta.entity
                   (id, project_id, entity_type, natural_key, name, qualified_name,
                    properties, ontology_version, revision, resolution,
                    first_seen_rev, last_seen_rev, projection_seq)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'RESOLVED', $9, $9, 1)
                 ON CONFLICT (project_id, entity_type, natural_key)
                 DO UPDATE SET
                   name = EXCLUDED.name,
                   qualified_name = EXCLUDED.qualified_name,
                   properties = EXCLUDED.properties,
                   revision = EXCLUDED.revision,
                   last_seen_rev = EXCLUDED.last_seen_rev,
                   projection_seq = graph_meta.entity.projection_seq + 1,
                   deleted_at = NULL
                 RETURNING projection_seq",
            )
            .bind(node.id)
            .bind(project_id)
            .bind(entity_type)
            .bind(&natural_key)
            .bind(&name)
            .bind(Option::<String>::None)
            .bind(&properties)
            .bind(&ontology_version)
            .bind(&revision)
            .fetch_one(&mut **tx)
            .await?
            .get("projection_seq");
            known.insert(node.id);
            synced += 1;
            if !queue {
                continue;
            }

            let payload = json!({
                "project_id": project_id,
                "entity_id": node.id,
                "uid": format!("{project_id}:{}", node.id),
                "entity_type": entity_type,
                "natural_key": natural_key,
                "name": name,
                "qualified_name": Value::Null,
                "revision": revision,
                "resolution": "RESOLVED",
                "seq": seq,
            });
            self.append_graph_event(tx, "entity", node.id, "DocumentNodeUpserted", &payload)
                .await?;
        }

        for node in nodes {
            let Some(child_type) = entity_type_for(&node.node_type) else {
                continue;
            };
            let Some(parent_id) = node.parent_id else {
                continue;
            };
            if !known.contains(&parent_id) {
                let exists = sqlx::query("SELECT 1 FROM graph_meta.kb_entity WHERE id = $1")
                    .bind(parent_id)
                    .fetch_optional(&mut **tx)
                    .await?
                    .is_some();
                if !exists {
                    continue;
                }
            }
            let parent_type: Option<String> =
                sqlx::query("SELECT entity_type FROM graph_meta.kb_entity WHERE id = $1")
                    .bind(parent_id)
                    .fetch_optional(&mut **tx)
                    .await?
                    .map(|row| row.get("entity_type"));
            let Some(parent_type) = parent_type else {
                continue;
            };
            let revision = revision_id.to_string();
            let rel_id = Uuid::new_v5(
                &project_id,
                format!("CONTAINS:{parent_id}:{}:{revision}", node.id).as_bytes(),
            );
            let inserted = sqlx::query(
                "INSERT INTO graph_meta.relationship
                   (id, project_id, src_id, dst_id, rel_type, resolution, confidence, revision,
                    projection_seq)
                 VALUES ($1, $2, $3, $4, 'CONTAINS', 'RESOLVED', 1.0, $5, 1)
                 ON CONFLICT (project_id, src_id, dst_id, rel_type, revision)
                 DO UPDATE SET
                   valid_to = NULL,
                   confidence = 1.0,
                   projection_seq = graph_meta.relationship.projection_seq + 1
                 RETURNING id, projection_seq",
            )
            .bind(rel_id)
            .bind(project_id)
            .bind(parent_id)
            .bind(node.id)
            .bind(&revision)
            .fetch_optional(&mut **tx)
            .await?;
            if let Some(row) = inserted.filter(|_| queue) {
                let edge_seq: i64 = row.get("projection_seq");
                let payload = json!({
                    "project_id": project_id,
                    "rel_id": rel_id,
                    "src_uid": format!("{project_id}:{parent_id}"),
                    "dst_uid": format!("{project_id}:{}", node.id),
                    "rel_type": "CONTAINS",
                    "src_type": parent_type,
                    "dst_type": child_type,
                    "revision": revision,
                    "resolution": "RESOLVED",
                    "confidence": 1.0,
                    "seq": edge_seq,
                });
                self.append_graph_event(
                    tx,
                    "relationship",
                    rel_id,
                    "RelationshipUpserted",
                    &payload,
                )
                .await?;
            }
        }

        if !queue && synced > 0 {
            self.mark_projection_gap(tx, project_id).await?;
        }
        Ok(synced)
    }

    pub async fn tombstone_document(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        document_id: Uuid,
    ) -> Result<i64, StoreError> {
        let rows = sqlx::query(
            "UPDATE graph_meta.entity
                SET deleted_at = now(), projection_seq = projection_seq + 1
              WHERE project_id = $1
                AND deleted_at IS NULL
                AND properties->>'document_id' = $2
              RETURNING id, projection_seq",
        )
        .bind(project_id)
        .bind(document_id.to_string())
        .fetch_all(&mut **tx)
        .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        sqlx::query(
            "UPDATE graph_meta.relationship
                SET valid_to = now()
              WHERE project_id = $1 AND valid_to IS NULL
                AND (src_id = ANY($2) OR dst_id = ANY($2))",
        )
        .bind(project_id)
        .bind(
            rows.iter()
                .map(|row| row.get::<Uuid, _>("id"))
                .collect::<Vec<_>>(),
        )
        .execute(&mut **tx)
        .await?;
        if self.projection_mode() == GraphProjectionMode::Off {
            self.mark_projection_gap(tx, project_id).await?;
            return Ok(rows.len() as i64);
        }
        for row in &rows {
            let entity_id: Uuid = row.get("id");
            let seq: i64 = row.get("projection_seq");
            let payload = json!({
                "project_id": project_id,
                "uid": format!("{project_id}:{entity_id}"),
                "entity_id": entity_id,
                "deleted_at": chrono::Utc::now().to_rfc3339(),
                "seq": seq,
            });
            self.append_graph_event(tx, "entity", entity_id, "ProjectionTombstone", &payload)
                .await?;
        }
        Ok(rows.len() as i64)
    }

    async fn append_graph_event(
        &self,
        tx: &mut Tx<'_>,
        aggregate: &str,
        aggregate_id: Uuid,
        event_type: &str,
        payload: &Value,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO core.outbox_event (aggregate, aggregate_id, event_type, payload)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(aggregate)
        .bind(aggregate_id)
        .bind(event_type)
        .bind(payload)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

impl Store {
    pub async fn graph_search_entities(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        query: &str,
        entity_type: Option<&str>,
        limit: i64,
        after: Option<(&str, Uuid)>,
    ) -> Result<Vec<GraphEntityRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, entity_type, natural_key, name, qualified_name, revision, resolution, properties,
                    projection_seq
               FROM graph_meta.kb_entity
              WHERE project_id = $1 AND deleted_at IS NULL
                AND ($2 = '' OR name ILIKE '%' || $2 || '%'
                     OR qualified_name ILIKE '%' || $2 || '%')
                AND ($3::text IS NULL OR entity_type = $3)
                AND ($5::text IS NULL OR (-similarity(name, $2), name, id)
                    > (-similarity($5, $2), $5, $6::uuid))
              ORDER BY similarity(name, $2) DESC, name, id
              LIMIT $4",
        )
        .bind(project_id)
        .bind(query)
        .bind(entity_type)
        .bind(limit)
        .bind(after.map(|(name, _)| name))
        .bind(after.map(|(_, id)| id))
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.iter().map(entity_row).collect())
    }

    pub async fn graph_entity(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        entity_id: Uuid,
    ) -> Result<Option<GraphEntityRow>, StoreError> {
        let row = sqlx::query(
            "SELECT id, entity_type, natural_key, name, qualified_name, revision, resolution, properties,
                    projection_seq
               FROM graph_meta.kb_entity
              WHERE project_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(project_id)
        .bind(entity_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(entity_row))
    }

    pub async fn graph_neighbors(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        entity_id: Uuid,
        rel_types: &[String],
        limit: i64,
    ) -> Result<Vec<GraphNeighborRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT e.id, e.entity_type, e.natural_key, e.name, e.qualified_name, e.revision, e.resolution,
                    e.properties, e.projection_seq, 1 AS depth,
                    CASE WHEN r.src_id = $2 THEN 'OUT' ELSE 'IN' END AS direction,
                    r.rel_type, r.confidence, r.revision AS edge_revision
               FROM graph_meta.kb_relationship r
               JOIN graph_meta.kb_entity e
                 ON e.id = CASE WHEN r.src_id = $2 THEN r.dst_id ELSE r.src_id END
              WHERE r.project_id = $1 AND r.valid_to IS NULL
                AND (r.src_id = $2 OR r.dst_id = $2)
                AND ($3::text[] = '{}' OR r.rel_type = ANY($3))
                AND e.project_id = $1 AND e.deleted_at IS NULL
              ORDER BY e.entity_type, e.name, e.id
              LIMIT $4",
        )
        .bind(project_id)
        .bind(entity_id)
        .bind(rel_types)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| GraphNeighborRow {
                entity: entity_row(row),
                direction: row.get("direction"),
                rel_type: row.get("rel_type"),
                confidence: row.get::<f32, _>("confidence"),
                edge_revision: row.get("edge_revision"),
                depth: row.get("depth"),
            })
            .collect())
    }

    pub async fn graph_subgraph(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        root: Uuid,
        depth: i32,
        limit: i64,
    ) -> Result<GraphSubgraph, StoreError> {
        let rows = sqlx::query(
            "WITH RECURSIVE walk(entity_id, depth, path) AS (
               SELECT $2::uuid, 0, ARRAY[$2::uuid]
               UNION ALL
               SELECT CASE WHEN r.src_id = w.entity_id THEN r.dst_id ELSE r.src_id END,
                      w.depth + 1,
                      w.path || CASE WHEN r.src_id = w.entity_id THEN r.dst_id ELSE r.src_id END
                 FROM walk w
                 JOIN graph_meta.kb_relationship r
                   ON (r.src_id = w.entity_id OR r.dst_id = w.entity_id)
                WHERE r.project_id = $1 AND r.valid_to IS NULL AND w.depth < $3
                  AND NOT (CASE WHEN r.src_id = w.entity_id THEN r.dst_id ELSE r.src_id END) = ANY(w.path)
             )
             SELECT e.id, e.entity_type, e.natural_key, e.name, e.qualified_name, e.revision, e.resolution,
                    e.properties, e.projection_seq, w.depth
               FROM (SELECT entity_id, min(depth) AS depth FROM walk GROUP BY entity_id) w
               JOIN graph_meta.kb_entity e
                 ON e.id = w.entity_id AND e.project_id = $1 AND e.deleted_at IS NULL
               LEFT JOIN corpus.doc_node n ON n.id = e.id AND n.revision_id::text = e.revision
              ORDER BY w.depth, n.ordinal NULLS LAST, e.name, e.id
              LIMIT $4",
        )
        .bind(project_id)
        .bind(root)
        .bind(depth)
        .bind(limit.saturating_add(1))
        .fetch_all(&mut **tx)
        .await?;
        let has_more = rows.len() > limit as usize;
        let nodes: Vec<GraphEntityRow> = rows.iter().take(limit as usize).map(entity_row).collect();
        let ids: Vec<Uuid> = nodes.iter().map(|node| node.id).collect();
        let edges = if ids.is_empty() {
            Vec::new()
        } else {
            let rows = sqlx::query(
                "SELECT id, src_id, dst_id, rel_type, resolution, confidence, revision,
                        projection_seq
                   FROM graph_meta.kb_relationship
                  WHERE project_id = $1 AND valid_to IS NULL
                    AND src_id = ANY($2) AND dst_id = ANY($2)",
            )
            .bind(project_id)
            .bind(&ids)
            .fetch_all(&mut **tx)
            .await?;
            rows.iter()
                .map(|row| GraphEdgeRow {
                    id: row.get("id"),
                    src_id: row.get("src_id"),
                    dst_id: row.get("dst_id"),
                    rel_type: row.get("rel_type"),
                    resolution: row.get("resolution"),
                    confidence: row.get::<f32, _>("confidence"),
                    revision: row.get("revision"),
                    projection_seq: row.get("projection_seq"),
                })
                .collect()
        };
        Ok(GraphSubgraph {
            nodes,
            edges,
            has_more,
        })
    }

    pub async fn graph_path(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        src: Uuid,
        dst: Uuid,
        max_depth: i32,
    ) -> Result<Option<GraphPathRow>, StoreError> {
        let row = sqlx::query(
            "WITH RECURSIVE search(node_id, path, rels, depth) AS (
               SELECT id, ARRAY[id], ARRAY[]::text[], 0
                 FROM graph_meta.kb_entity WHERE id = $2 AND project_id = $1
               UNION ALL
               SELECT CASE WHEN r.src_id = s.node_id THEN r.dst_id ELSE r.src_id END,
                      s.path || CASE WHEN r.src_id = s.node_id THEN r.dst_id ELSE r.src_id END,
                      s.rels || r.rel_type,
                      s.depth + 1
                 FROM search s
                 JOIN graph_meta.kb_relationship r
                   ON (r.src_id = s.node_id OR r.dst_id = s.node_id)
                WHERE r.project_id = $1 AND r.valid_to IS NULL AND s.depth < $4
                  AND NOT (CASE WHEN r.src_id = s.node_id THEN r.dst_id ELSE r.src_id END) = ANY(s.path)
             )
             SELECT path, rels FROM search
              WHERE node_id = $3
              ORDER BY depth
              LIMIT 1",
        )
        .bind(project_id)
        .bind(src)
        .bind(dst)
        .bind(max_depth)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let path: Vec<Uuid> = row.get("path");
        let rels: Vec<String> = row.get("rels");
        let rows = sqlx::query(
            "SELECT id, entity_type, natural_key, name, qualified_name, revision, resolution, properties,
                    projection_seq
               FROM graph_meta.kb_entity
              WHERE project_id = $1 AND id = ANY($2) AND deleted_at IS NULL",
        )
        .bind(project_id)
        .bind(&path)
        .fetch_all(&mut **tx)
        .await?;
        let by_id: std::collections::HashMap<Uuid, GraphEntityRow> = rows
            .iter()
            .map(|row| (row.get("id"), entity_row(row)))
            .collect();
        let nodes = path
            .iter()
            .filter_map(|id| by_id.get(id).cloned())
            .collect();
        Ok(Some(GraphPathRow {
            nodes,
            rel_types: rels,
        }))
    }

    pub async fn graph_traceability(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        entity_id: Uuid,
        depth: i32,
        limit: i64,
    ) -> Result<(Vec<GraphEntityRow>, Vec<GraphEntityRow>), StoreError> {
        let ancestors = sqlx::query(
            "WITH RECURSIVE up(id, depth, path) AS (
               SELECT $2::uuid, 0, ARRAY[$2::uuid]
               UNION ALL
               SELECT r.src_id, u.depth + 1, u.path || r.src_id
                 FROM up u
                 JOIN graph_meta.kb_relationship r ON r.dst_id = u.id
                WHERE r.project_id = $1 AND r.valid_to IS NULL AND u.depth < $3
                  AND NOT r.src_id = ANY(u.path)
             )
             SELECT DISTINCT ON (e.id)
                    e.id, e.entity_type, e.natural_key, e.name, e.qualified_name, e.revision, e.resolution,
                    e.properties, e.projection_seq, u.depth
               FROM up u
               JOIN graph_meta.kb_entity e ON e.id = u.id AND e.project_id = $1 AND e.deleted_at IS NULL
              WHERE u.depth > 0
              ORDER BY e.id, u.depth
              LIMIT $4",
        )
        .bind(project_id)
        .bind(entity_id)
        .bind(depth)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        let descendants = sqlx::query(
            "WITH RECURSIVE down(id, depth, path) AS (
               SELECT $2::uuid, 0, ARRAY[$2::uuid]
               UNION ALL
               SELECT r.dst_id, d.depth + 1, d.path || r.dst_id
                 FROM down d
                 JOIN graph_meta.kb_relationship r ON r.src_id = d.id
                WHERE r.project_id = $1 AND r.valid_to IS NULL AND d.depth < $3
                  AND NOT r.dst_id = ANY(d.path)
             )
             SELECT DISTINCT ON (e.id)
                    e.id, e.entity_type, e.natural_key, e.name, e.qualified_name, e.revision, e.resolution,
                    e.properties, e.projection_seq, d.depth
               FROM down d
               JOIN graph_meta.kb_entity e ON e.id = d.id AND e.project_id = $1 AND e.deleted_at IS NULL
              WHERE d.depth > 0
              ORDER BY e.id, d.depth
              LIMIT $4",
        )
        .bind(project_id)
        .bind(entity_id)
        .bind(depth)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok((
            ancestors.iter().map(entity_row).collect(),
            descendants.iter().map(entity_row).collect(),
        ))
    }

    pub async fn graph_entities_page(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        after_id: Uuid,
        limit: i64,
    ) -> Result<Vec<GraphEntityRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, entity_type, natural_key, name, qualified_name, revision, resolution, properties,
                    projection_seq
               FROM graph_meta.kb_entity
              WHERE project_id = $1 AND deleted_at IS NULL AND id > $2
              ORDER BY id
              LIMIT $3",
        )
        .bind(project_id)
        .bind(after_id)
        .bind(limit.clamp(1, 10_000))
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.iter().map(entity_row).collect())
    }

    pub async fn graph_relationships_page(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        after_id: Uuid,
        limit: i64,
    ) -> Result<Vec<GraphEdgeRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, src_id, dst_id, rel_type, resolution, confidence, revision,
                    projection_seq
               FROM graph_meta.kb_relationship
              WHERE project_id = $1 AND valid_to IS NULL AND id > $2
              ORDER BY id
              LIMIT $3",
        )
        .bind(project_id)
        .bind(after_id)
        .bind(limit.clamp(1, 10_000))
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| GraphEdgeRow {
                id: row.get("id"),
                src_id: row.get("src_id"),
                dst_id: row.get("dst_id"),
                rel_type: row.get("rel_type"),
                resolution: row.get("resolution"),
                confidence: row.get::<f32, _>("confidence"),
                revision: row.get("revision"),
                projection_seq: row.get("projection_seq"),
            })
            .collect())
    }

    pub async fn graph_outbox_head_seq(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<i64, StoreError> {
        Ok(sqlx::query(
            "SELECT COALESCE(max(seq), 0) AS seq FROM core.outbox_event
                              WHERE payload->>'project_id' = $1
                                AND graph_meta.is_kb_event(event_type, payload)",
        )
        .bind(project_id.to_string())
        .fetch_one(&mut **tx)
        .await?
        .get("seq"))
    }

    pub async fn graph_project_counts(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<(i64, i64), StoreError> {
        let row = sqlx::query(
            "SELECT
               (SELECT count(*) FROM graph_meta.kb_entity
                 WHERE project_id = $1 AND deleted_at IS NULL) AS nodes,
               (SELECT count(*) FROM graph_meta.kb_relationship
                 WHERE project_id = $1 AND valid_to IS NULL) AS rels",
        )
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok((row.get("nodes"), row.get("rels")))
    }

    pub async fn list_project_ids(&self, tx: &mut Tx<'_>) -> Result<Vec<Uuid>, StoreError> {
        let rows = sqlx::query("SELECT id FROM core.project ORDER BY id")
            .fetch_all(&mut **tx)
            .await?;
        Ok(rows.iter().map(|row| row.get("id")).collect())
    }

    pub async fn pending_event_count(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "SELECT count(*) AS n FROM core.outbox_event
              WHERE published_at IS NULL AND NOT dead_letter
                       AND graph_meta.is_kb_event(event_type, payload)
                AND payload->>'project_id' = $1",
        )
        .bind(project_id.to_string())
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("n"))
    }

    pub async fn insert_projection_drift(
        &self,
        tx: &mut Tx<'_>,
        drift: &NewProjectionDrift,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO graph_meta.projection_drift
               (project_id, pg_nodes, pg_relationships, neo4j_nodes,
                neo4j_relationships, drift_rate, degraded)
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(drift.project_id)
        .bind(drift.pg_nodes)
        .bind(drift.pg_relationships)
        .bind(drift.neo4j_nodes)
        .bind(drift.neo4j_relationships)
        .bind(drift.drift_rate)
        .bind(drift.degraded)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn latest_projection_drift(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Option<(DateTime<Utc>, f64, bool, i64, i64, i64, i64)>, StoreError> {
        let row = sqlx::query(
            "SELECT checked_at, drift_rate::float8 AS drift_rate, degraded, pg_nodes,
                    pg_relationships, neo4j_nodes, neo4j_relationships
               FROM graph_meta.projection_drift
              WHERE project_id = $1
              ORDER BY checked_at DESC, id DESC
              LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(|row| {
            (
                row.get("checked_at"),
                row.get("drift_rate"),
                row.get("degraded"),
                row.get("pg_nodes"),
                row.get("pg_relationships"),
                row.get("neo4j_nodes"),
                row.get("neo4j_relationships"),
            )
        }))
    }

    pub async fn begin_graph_snapshot(
        &self,
        project: domain::ProjectId,
    ) -> Result<Tx<'_>, StoreError> {
        let mut tx = self.begin_unscoped().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        self.scope_worker_transaction(&mut tx, project).await?;
        Ok(tx)
    }

    pub async fn create_projection_build(
        &self,
        tx: &mut Tx<'_>,
        build_id: Uuid,
        project_id: Uuid,
        shadow_label: &str,
        base_event_seq: i64,
    ) -> Result<(), StoreError> {
        // 同一プロジェクトの投影ロック取得済み。停止した旧プロセスの予約だけを閉じる。
        sqlx::query(
            "UPDATE graph_meta.projection_build SET status='FAILED', finished_at=now()
                     WHERE project_id=$1 AND status IN ('BUILDING','VERIFYING','READY')",
        )
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO graph_meta.projection_build
               (build_id, project_id, status, shadow_label, base_event_seq)
             VALUES ($1, $2, 'BUILDING', $3, $4)",
        )
        .bind(build_id)
        .bind(project_id)
        .bind(shadow_label)
        .bind(base_event_seq)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn update_projection_build(
        &self,
        tx: &mut Tx<'_>,
        build_id: Uuid,
        status: &str,
        entities_written: i64,
        relationships_written: i64,
        drift_rate: Option<f64>,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE graph_meta.projection_build
                SET status = $2,
                    entities_written = $3,
                    relationships_written = $4,
                    drift_rate = $5,
                    finished_at = CASE
                        WHEN $2 IN ('SWITCHED','FAILED','ABORTED') THEN now()
                        ELSE finished_at
                    END
              WHERE build_id = $1 AND project_id=core.current_project()
                AND ((status='BUILDING' AND $2='VERIFYING')
                  OR (status='VERIFYING' AND $2='READY')
                  OR (status='READY' AND $2='SWITCHED')
                  OR (status IN ('BUILDING','VERIFYING','READY') AND $2 IN ('FAILED','ABORTED')))",
        )
        .bind(build_id)
        .bind(status)
        .bind(entities_written)
        .bind(relationships_written)
        .bind(drift_rate)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn projection_build_status(
        &self,
        tx: &mut Tx<'_>,
        build_id: Uuid,
    ) -> Result<Option<String>, StoreError> {
        let row = sqlx::query("SELECT status FROM graph_meta.projection_build WHERE build_id = $1")
            .bind(build_id)
            .fetch_optional(&mut **tx)
            .await?;
        Ok(row.map(|row| row.get("status")))
    }

    pub async fn latest_projection_build(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<
        Option<(
            Uuid,
            String,
            String,
            Option<f64>,
            i64,
            i64,
            Option<DateTime<Utc>>,
        )>,
        StoreError,
    > {
        let row = sqlx::query(
            "SELECT build_id, status, shadow_label, drift_rate::float8 AS drift_rate,
                    entities_written, relationships_written, finished_at
               FROM graph_meta.projection_build
              WHERE project_id = $1
              ORDER BY started_at DESC
              LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(|row| {
            (
                row.get("build_id"),
                row.get("status"),
                row.get("shadow_label"),
                row.get::<Option<f64>, _>("drift_rate"),
                row.get("entities_written"),
                row.get("relationships_written"),
                row.get("finished_at"),
            )
        }))
    }

    pub async fn abort_projection_build(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Option<(Uuid, String)>, StoreError> {
        let row = sqlx::query(
            "UPDATE graph_meta.projection_build
                SET status = 'ABORTED', finished_at = now()
              WHERE project_id = $1 AND status IN ('BUILDING','VERIFYING')
              RETURNING build_id, shadow_label",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|row| (row.get("build_id"), row.get("shadow_label"))))
    }

    pub async fn published_ontology_version(&self, tx: &mut Tx<'_>) -> Result<String, StoreError> {
        let row = sqlx::query(
            "SELECT version FROM graph_meta.ontology_version
              WHERE status = 'PUBLISHED' AND (project_id = core.current_project() OR is_kb_template)
              ORDER BY is_kb_template, published_at DESC NULLS LAST
              LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row
            .map(|row| row.get("version"))
            .unwrap_or_else(|| "v1".to_string()))
    }

    pub async fn graph_last_event_seq(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "SELECT last_event_seq FROM graph_meta.projection_state WHERE project_id = $1",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|row| row.get("last_event_seq")).unwrap_or(0))
    }
}

#[derive(Debug, Clone)]
pub struct OntologyRow {
    pub version: String,
    pub status: String,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
    pub entity_types: Value,
    pub relation_types: Value,
}

impl Store {
    pub async fn published_ontology(
        &self,
        tx: &mut Tx<'_>,
    ) -> Result<Option<OntologyRow>, StoreError> {
        let row = sqlx::query(
            "SELECT v.version, v.status, v.published_at,
                    COALESCE((SELECT json_agg(json_build_object(
                       'name', t.name, 'display_name_ja', t.display_name_ja,
                       'parent_type', t.parent_type, 'is_abstract', t.is_abstract,
                       'properties_schema', t.properties_schema) ORDER BY t.name)
                       FROM graph_meta.entity_type t WHERE t.ontology_version_id = v.id), '[]') AS entity_types,
                    COALESCE((SELECT json_agg(json_build_object(
                       'name', r.name, 'display_name_ja', r.display_name_ja,
                       'source_types', r.source_types, 'target_types', r.target_types,
                       'cardinality', r.cardinality, 'is_transitive', r.is_transitive,
                       'properties_schema', r.properties_schema) ORDER BY r.name)
                       FROM graph_meta.relation_type r WHERE r.ontology_version_id = v.id), '[]') AS relation_types
               FROM graph_meta.ontology_version v
              WHERE v.status = 'PUBLISHED' AND (v.project_id = core.current_project() OR v.is_kb_template)
              ORDER BY v.is_kb_template, v.published_at DESC NULLS LAST
              LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|row| OntologyRow {
            version: row.get("version"),
            status: row.get("status"),
            published_at: row.get("published_at"),
            entity_types: row.get("entity_types"),
            relation_types: row.get("relation_types"),
        }))
    }

    /// 編集中の DRAFT 版（あれば）。
    pub async fn ontology_draft(
        &self,
        tx: &mut Tx<'_>,
    ) -> Result<Option<(Uuid, String, Option<Uuid>)>, StoreError> {
        let row = sqlx::query(
            "SELECT id, version, based_on FROM graph_meta.ontology_version
              WHERE status = 'DRAFT' AND project_id = core.current_project()
              ORDER BY version DESC
              LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|row| (row.get("id"), row.get("version"), row.get("based_on"))))
    }

    /// 版の一覧（新しい順）。基底を選ばせるために使う。
    pub async fn ontology_versions(
        &self,
        tx: &mut Tx<'_>,
    ) -> Result<Vec<OntologyVersionRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, version, status, published_at FROM graph_meta.ontology_version
              WHERE project_id = core.current_project() OR is_kb_template
              ORDER BY is_kb_template, published_at DESC NULLS FIRST, version DESC",
        )
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| OntologyVersionRow {
                id: row.get("id"),
                version: row.get("version"),
                status: row.get("status"),
                published_at: row.get("published_at"),
            })
            .collect())
    }

    /// 編集中の DRAFT を破棄する（型・関係型ごと消す）。
    ///
    /// 公開版には触らない。「編集をやめる」ための操作で、
    /// 途中まで作った型を残すと次の DRAFT に混ざる。
    pub async fn discard_ontology_draft(&self, tx: &mut Tx<'_>) -> Result<bool, StoreError> {
        let Some((id, _label, _based_on)) = self.ontology_draft(tx).await? else {
            return Ok(false);
        };
        sqlx::query("DELETE FROM graph_meta.entity_type WHERE ontology_version_id = $1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM graph_meta.relation_type WHERE ontology_version_id = $1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM graph_meta.ontology_version WHERE id = $1 AND status = 'DRAFT'")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        Ok(true)
    }

    /// 版が存在するか（`based_on` の妥当性確認に使う）。
    pub async fn ontology_version_exists(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
    ) -> Result<bool, StoreError> {
        let found: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM graph_meta.ontology_version WHERE id = $1
             AND status <> 'DRAFT' AND (project_id = core.current_project() OR is_kb_template)",
        )
        .bind(version_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(found.is_some())
    }

    /// 版を複製して DRAFT を作る。既に DRAFT があればそれを返す
    /// （編集中の版を黙って作り直すと、作業中の変更が消える）。
    ///
    /// `base` を渡すとその版から複製する（DEPRECATED も可）。
    /// 渡さなければ現在の公開版。
    pub async fn create_ontology_draft(
        &self,
        tx: &mut Tx<'_>,
        version: &str,
        base: Option<Uuid>,
    ) -> Result<(Uuid, String), StoreError> {
        if let Some((id, label, _based_on)) = self.ontology_draft(tx).await? {
            return Ok((id, label));
        }
        let source: Option<Uuid> = match base {
            Some(id) => Some(id),
            None => {
                sqlx::query_scalar(
                    "SELECT id FROM graph_meta.ontology_version
                  WHERE status = 'PUBLISHED' AND (project_id = core.current_project() OR is_kb_template)
                  ORDER BY is_kb_template, published_at DESC NULLS LAST
                  LIMIT 1",
                )
                .fetch_optional(&mut **tx)
                .await?
            }
        };
        let row = sqlx::query(
            "INSERT INTO graph_meta.ontology_version (project_id, version, status, based_on)
             VALUES (core.current_project(), $1, 'DRAFT', $2)
             RETURNING id",
        )
        .bind(version)
        .bind(source)
        .fetch_one(&mut **tx)
        .await?;
        let target: Uuid = row.get("id");
        if let Some(source) = source {
            sqlx::query(
                "INSERT INTO graph_meta.entity_type
                   (ontology_version_id, name, display_name_ja, parent_type, is_abstract,
                    properties_schema)
                 SELECT $2, name, display_name_ja, parent_type, is_abstract, properties_schema
                   FROM graph_meta.entity_type WHERE ontology_version_id = $1",
            )
            .bind(source)
            .bind(target)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "INSERT INTO graph_meta.relation_type
                   (ontology_version_id, name, display_name_ja, source_types, target_types,
                    cardinality, is_transitive, properties_schema)
                 SELECT $2, name, display_name_ja, source_types, target_types, cardinality,
                        is_transitive, properties_schema
                   FROM graph_meta.relation_type WHERE ontology_version_id = $1",
            )
            .bind(source)
            .bind(target)
            .execute(&mut **tx)
            .await?;
        }
        Ok((target, version.to_owned()))
    }

    /// 指定バージョンの型一覧。
    pub async fn ontology_types(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
    ) -> Result<(serde_json::Value, serde_json::Value), StoreError> {
        let row = sqlx::query(
            "SELECT COALESCE((SELECT json_agg(json_build_object(
                       'name', t.name, 'display_name_ja', t.display_name_ja,
                       'parent_type', t.parent_type, 'is_abstract', t.is_abstract,
                       'properties_schema', t.properties_schema) ORDER BY t.name)
                       FROM graph_meta.entity_type t WHERE t.ontology_version_id = $1), '[]') AS entity_types,
                    COALESCE((SELECT json_agg(json_build_object(
                       'name', r.name, 'display_name_ja', r.display_name_ja,
                       'source_types', r.source_types, 'target_types', r.target_types,
                       'cardinality', r.cardinality, 'is_transitive', r.is_transitive,
                       'properties_schema', r.properties_schema)
                       ORDER BY r.name)
                       FROM graph_meta.relation_type r WHERE r.ontology_version_id = $1), '[]') AS relation_types",
        )
        .bind(version_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok((row.get("entity_types"), row.get("relation_types")))
    }

    /// DRAFT の型を追加 / 更新する（name が同じなら上書き）。
    pub async fn upsert_ontology_entity_type(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
        entity_type: &crate::graph::OntologyEntityTypeDraft,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO graph_meta.entity_type
               (ontology_version_id, name, display_name_ja, parent_type, is_abstract,
                properties_schema)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (ontology_version_id, name)
             DO UPDATE SET display_name_ja = EXCLUDED.display_name_ja,
                           parent_type = EXCLUDED.parent_type,
                           is_abstract = EXCLUDED.is_abstract,
                           properties_schema = EXCLUDED.properties_schema",
        )
        .bind(version_id)
        .bind(&entity_type.name)
        .bind(&entity_type.display_name_ja)
        .bind(&entity_type.parent_type)
        .bind(entity_type.is_abstract)
        .bind(&entity_type.properties_schema)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn delete_ontology_entity_type(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
        name: &str,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "DELETE FROM graph_meta.entity_type
              WHERE ontology_version_id = $1 AND name = $2",
        )
        .bind(version_id)
        .bind(name)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// DRAFT の関係型を追加 / 更新する。
    pub async fn upsert_ontology_relation_type(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
        relation: &OntologyRelationTypeDraft,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO graph_meta.relation_type
               (ontology_version_id, name, display_name_ja, source_types, target_types,
                cardinality, is_transitive, properties_schema)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (ontology_version_id, name)
             DO UPDATE SET display_name_ja = EXCLUDED.display_name_ja,
                           source_types = EXCLUDED.source_types,
                           target_types = EXCLUDED.target_types,
                           cardinality = EXCLUDED.cardinality,
                           is_transitive = EXCLUDED.is_transitive,
                           properties_schema = EXCLUDED.properties_schema",
        )
        .bind(version_id)
        .bind(&relation.name)
        .bind(&relation.display_name_ja)
        .bind(&relation.source_types)
        .bind(&relation.target_types)
        .bind(&relation.cardinality)
        .bind(relation.is_transitive)
        .bind(&relation.properties_schema)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn delete_ontology_relation_type(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
        name: &str,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "DELETE FROM graph_meta.relation_type
              WHERE ontology_version_id = $1 AND name = $2",
        )
        .bind(version_id)
        .bind(name)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// DRAFT を公開する。他の PUBLISHED は DEPRECATED に落とす。
    pub async fn rename_ontology_draft(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        label: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE graph_meta.ontology_version SET version=$2
            WHERE id=$1 AND project_id=core.current_project() AND status='DRAFT' RETURNING id",
        )
        .bind(id)
        .bind(label)
        .fetch_one(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn promote_ontology_draft(
        &self,
        tx: &mut Tx<'_>,
        version_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE graph_meta.ontology_version SET status = 'DEPRECATED'
              WHERE project_id = core.current_project() AND status = 'PUBLISHED' AND id <> $1",
        )
        .bind(version_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE graph_meta.ontology_version
                SET status = 'PUBLISHED', published_at = now(), published_by = $2
              WHERE id = $1 AND status = 'DRAFT' AND project_id = core.current_project() RETURNING id",
        )
        .bind(version_id)
        .bind(user_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn lock_ontology(&self, tx: &mut Tx<'_>) -> Result<(), StoreError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('ontology:' || core.current_project()::text, 0))")
            .execute(&mut **tx).await?;
        Ok(())
    }

    pub async fn ontology_label_exists(
        &self,
        tx: &mut Tx<'_>,
        version: &str,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM graph_meta.ontology_version
            WHERE version = $1 AND (project_id = core.current_project() OR is_kb_template))",
        )
        .bind(version)
        .fetch_one(&mut **tx)
        .await?)
    }
}

fn entity_row(row: &sqlx::postgres::PgRow) -> GraphEntityRow {
    GraphEntityRow {
        id: row.get("id"),
        entity_type: row.get("entity_type"),
        natural_key: row.get("natural_key"),
        name: row.get("name"),
        qualified_name: row.get("qualified_name"),
        revision: row.get("revision"),
        resolution: row.get("resolution"),
        properties: row.get("properties"),
        projection_seq: row.get("projection_seq"),
    }
}

fn entity_type_for(node_type: &str) -> Option<&'static str> {
    match node_type {
        "DOCUMENT" => Some("Document"),
        "SHEET" => Some("Sheet"),
        "SECTION" => Some("Section"),
        "REGION" => Some("Region"),
        "TABLE" => Some("Table"),
        _ => None,
    }
}

/// 本文や引用をラベルとして複製しない。原本の参照には properties.locator を使う。
fn node_name(node: &NodeDraft, title: &str) -> String {
    let title: String = title.chars().take(80).collect();
    let pos = &node.locator;
    let location = if node.node_type == "DOCUMENT" {
        return title;
    } else if let Some(sheet) = pos.get("sheet").and_then(Value::as_str) {
        let range = pos.get("range").and_then(Value::as_str).unwrap_or("");
        format!("{sheet}!{range}").trim_end_matches('!').to_owned()
    } else if let Some(page) = pos.get("page").and_then(Value::as_i64) {
        format!("p.{page}")
    } else if let Some(slide) = pos.get("slide").and_then(Value::as_i64) {
        format!("slide {slide}")
    } else {
        format!("{} #{}", node.node_type, node.ordinal + 1)
    };
    format!(
        "{title} / {}",
        location.chars().take(80).collect::<String>()
    )
}

impl Store {
    /// 改版切替: 旧 revision のグラフ実体を tombstone し、
    /// projector 向けに `DocumentRevisionSuperseded` を積む。
    pub async fn supersede_document_revision(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        document_id: Uuid,
        old_revision: Uuid,
        new_revision: Uuid,
    ) -> Result<u64, StoreError> {
        let result = sqlx::query(
            "UPDATE graph_meta.entity
                SET deleted_at = now()
              WHERE project_id = $1 AND revision = $2
                AND properties->>'document_id' = $3",
        )
        .bind(project_id)
        .bind(old_revision.to_string())
        .bind(document_id.to_string())
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE graph_meta.relationship r
                SET valid_to = now()
              WHERE r.project_id = $1 AND r.valid_to IS NULL
                AND (r.src_id IN (SELECT id FROM graph_meta.entity
                                   WHERE project_id = $1 AND revision = $2
                                     AND properties->>'document_id' = $3)
                  OR r.dst_id IN (SELECT id FROM graph_meta.entity
                                   WHERE project_id = $1 AND revision = $2
                                     AND properties->>'document_id' = $3))",
        )
        .bind(project_id)
        .bind(old_revision.to_string())
        .bind(document_id.to_string())
        .execute(&mut **tx)
        .await?;
        if self.projection_mode() == GraphProjectionMode::Off {
            if result.rows_affected() > 0 {
                self.mark_projection_gap(tx, project_id).await?;
            }
            return Ok(result.rows_affected());
        }
        let payload = json!({
            "project_id": project_id,
            "document_id": document_id,
            "old_revision": old_revision.to_string(),
            "new_revision": new_revision.to_string(),
            "seq": 0,
        });
        self.append_graph_event(
            tx,
            "revision",
            document_id,
            "DocumentRevisionSuperseded",
            &payload,
        )
        .await?;
        Ok(result.rows_affected())
    }
}

/// DRAFT へ書き込む型。契約（`contracts::OntologyEntityType`）と同じ形。
#[derive(Debug, Clone)]
pub struct OntologyEntityTypeDraft {
    pub name: String,
    pub display_name_ja: String,
    pub parent_type: Option<String>,
    pub is_abstract: bool,
    pub properties_schema: serde_json::Value,
}

/// DRAFT へ書き込む関係型。契約（`contracts::OntologyRelationType`）と同じ形。
#[derive(Debug, Clone)]
pub struct OntologyRelationTypeDraft {
    pub name: String,
    pub display_name_ja: String,
    pub source_types: Vec<String>,
    pub target_types: Vec<String>,
    pub cardinality: String,
    pub is_transitive: bool,
    pub properties_schema: serde_json::Value,
}

/// 版一覧の 1 行。
#[derive(Debug, Clone)]
pub struct OntologyVersionRow {
    pub id: Uuid,
    pub version: String,
    pub status: String,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_labels_use_positions_and_never_copy_page_text() {
        let mut node = NodeDraft {
            id: Uuid::new_v4(),
            revision_id: Uuid::new_v4(),
            parent_id: None,
            node_type: "SECTION".into(),
            locator: json!({"page": 7}),
            ordinal: 6,
            text: Some("本文を含めない".into()),
            meta: json!({}),
        };
        assert_eq!(node_name(&node, "基本設計"), "基本設計 / p.7");
        node.locator = json!({"sheet":"顧客","range":"C3:F4"});
        assert_eq!(node_name(&node, "項目一覧"), "項目一覧 / 顧客!C3:F4");
    }
}
