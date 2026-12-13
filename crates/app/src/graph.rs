use std::collections::BTreeMap;

use chrono::Utc;
use contracts::{
    ErrorCode, GraphEdge, GraphEntity, GraphEntitySearchResponse, GraphNeighbor,
    GraphNeighborsResponse, GraphPathResponse, GraphStatsResponse, GraphSubgraphResponse,
    OntologyEntityType, OntologyRelationType, OntologyResponse, TraceabilityResponse,
};
use domain::{Permission, ProjectId};
use uuid::Uuid;

use crate::auth::Authenticated;
use crate::error::AppError;
use crate::explorer::{decode_cursor, encode_cursor};
use crate::App;

impl App {
    // Called only inside the project advisory lock. The token includes the
    // draft's identity, so discarding/recreating identical content is a conflict.
    async fn check_draft_tag(
        &self,
        tx: &mut store::Tx<'_>,
        expected: &str,
    ) -> Result<(), AppError> {
        let conflict = AppError::Conflict(ErrorCode::ConflictRevisionSuperseded);
        let Some((id, _, _)) = self.store().ontology_draft(tx).await? else {
            return Err(conflict);
        };
        let (entities, relations) = self.store().ontology_types(tx, id).await?;
        if draft_tag(id, &entities, &relations) != expected {
            return Err(conflict);
        }
        Ok(())
    }

    pub async fn graph_ontology(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<OntologyResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let row = self
            .store()
            .published_ontology(&mut tx)
            .await?
            .ok_or_else(|| AppError::NotFound(ErrorCode::NotFound))?;
        store::commit(tx).await?;
        let entity_types: Vec<OntologyEntityType> = serde_json::from_value(row.entity_types)
            .map_err(|e| AppError::Validation(e.to_string()))?;
        let relation_types: Vec<OntologyRelationType> = serde_json::from_value(row.relation_types)
            .map_err(|e| AppError::Validation(e.to_string()))?;
        Ok(OntologyResponse {
            draft_etag: None,
            id: None,
            based_on: None,
            version: row.version,
            status: row.status,
            published_at: row.published_at,
            entity_types,
            relation_types,
        })
    }

    pub async fn graph_search(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        query: &str,
        entity_type: Option<&str>,
        limit: i64,
        cursor: Option<&str>,
    ) -> Result<GraphEntitySearchResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let limit = limit.clamp(1, 100);
        // Use the exact same ordering as PostgreSQL, including UUID ties.
        // Keep the anchor name even if the preceding page is later removed.
        let scope = serde_json::json!([project.0, query, entity_type]);
        let anchor = cursor.map(decode_cursor).transpose()?;
        let after = anchor
            .as_ref()
            .map(|value| {
                let invalid = || AppError::Validation("検索条件とカーソルが一致しません".into());
                if value["scope"] != scope {
                    return Err(invalid());
                }
                let name = value["name"].as_str().ok_or_else(invalid)?;
                let id = value["id"]
                    .as_str()
                    .and_then(|id| id.parse::<Uuid>().ok())
                    .ok_or_else(invalid)?;
                Ok((name, id))
            })
            .transpose()?;
        let mut tx = self.store().begin_scoped(project).await?;
        let mut rows = self
            .store()
            .graph_search_entities(&mut tx, project.0, query, entity_type, limit + 1, after)
            .await?;
        store::commit(tx).await?;
        let has_more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = if has_more {
            rows.last().map(|row| {
                encode_cursor(&serde_json::json!({
                    "scope": scope, "name": row.name, "id": row.id
                }))
            })
        } else {
            None
        };
        Ok(GraphEntitySearchResponse {
            items: rows.into_iter().map(entity).collect(),
            next_cursor,
            has_more,
        })
    }

    pub async fn graph_neighbors(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        entity_id: Uuid,
        rel_types: Vec<String>,
        limit: i64,
    ) -> Result<GraphNeighborsResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let rows = self
            .store()
            .graph_neighbors(
                &mut tx,
                project.0,
                entity_id,
                &rel_types,
                limit.clamp(1, 200),
            )
            .await?;
        store::commit(tx).await?;
        Ok(GraphNeighborsResponse {
            items: rows
                .into_iter()
                .map(|row| GraphNeighbor {
                    entity: entity(row.entity),
                    relation: row.rel_type,
                    direction: row.direction,
                    confidence: row.confidence,
                    revision: row.edge_revision,
                    depth: row.depth,
                })
                .collect(),
        })
    }

    pub async fn graph_subgraph(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        root: Uuid,
        depth: i32,
        limit: i64,
    ) -> Result<GraphSubgraphResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let graph = self
            .store()
            .graph_subgraph(
                &mut tx,
                project.0,
                root,
                depth.clamp(1, 3),
                limit.clamp(1, 500),
            )
            .await?;
        store::commit(tx).await?;
        Ok(GraphSubgraphResponse {
            root_id: root,
            has_more: graph.has_more,
            nodes: graph.nodes.into_iter().map(entity).collect(),
            edges: graph.edges.into_iter().map(edge).collect(),
        })
    }

    pub async fn graph_path(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        src: Uuid,
        dst: Uuid,
        max_depth: i32,
    ) -> Result<Option<GraphPathResponse>, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let path = self
            .store()
            .graph_path(&mut tx, project.0, src, dst, max_depth.clamp(1, 3))
            .await?;
        store::commit(tx).await?;
        Ok(path.map(|path| GraphPathResponse {
            nodes: path.nodes.into_iter().map(entity).collect(),
            relations: path.rel_types,
        }))
    }

    pub async fn graph_traceability(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        entity_id: Uuid,
        depth: i32,
        limit: i64,
    ) -> Result<TraceabilityResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let target = self
            .store()
            .graph_entity(&mut tx, project.0, entity_id)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        let (ancestors, descendants) = self
            .store()
            .graph_traceability(
                &mut tx,
                project.0,
                entity_id,
                depth.clamp(1, 3),
                limit.clamp(1, 200),
            )
            .await?;
        store::commit(tx).await?;
        Ok(TraceabilityResponse {
            entity: entity(target),
            ancestors: ancestors.into_iter().map(entity).collect(),
            descendants: descendants.into_iter().map(entity).collect(),
        })
    }

    pub async fn graph_stats(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<GraphStatsResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let projection_mode = self.store().projection_mode();
        let mut tx = self.store().begin_graph_snapshot(project).await?;
        let rebuild_required = self
            .store()
            .projection_gap(&mut tx, project.0)
            .await?
            .is_some();
        let (pg_nodes, pg_relationships) = self
            .store()
            .graph_project_counts(&mut tx, project.0)
            .await?;
        let last_event_seq = self
            .store()
            .graph_last_event_seq(&mut tx, project.0)
            .await?;
        let pending_events = self.store().pending_event_count(&mut tx, project.0).await?;
        let drift = self
            .store()
            .latest_projection_drift(&mut tx, project.0)
            .await?;
        let build = self
            .store()
            .latest_projection_build(&mut tx, project.0)
            .await?;
        let ontology_version = self.store().published_ontology_version(&mut tx).await?;
        store::commit(tx).await?;
        // **未接続と 0 件を区別する。** `unwrap_or((0,0))` だと Neo4j を止めただけで
        // drift_rate が 1.0 になり「100% 漂流」の誤報になる。
        let counts = neo4j_counts(projection_mode, project.0).await;
        let (neo4j_nodes, neo4j_relationships) = match counts {
            Some((nodes, relationships)) => (Some(nodes), Some(relationships)),
            None => (None, None),
        };
        // 同数のまま内容が変わった場合も、再構築前は整合と表示しない。
        let drift_rate = counts
            .filter(|_| !rebuild_required)
            .map(|counts| graph_drift((pg_nodes, pg_relationships), counts));
        Ok(GraphStatsResponse {
            projection_mode,
            rebuild_required,
            pg_nodes,
            pg_relationships,
            neo4j_nodes,
            neo4j_relationships,
            drift_rate,
            last_event_seq,
            ontology_version,
            pending_events,
            last_drift_checked_at: drift.as_ref().map(|row| row.0),
            last_drift_rate: drift.as_ref().map(|row| row.1),
            drift_degraded: projection_mode == contracts::GraphProjectionMode::Live
                && (rebuild_required || drift.as_ref().is_some_and(|row| row.2)),
            last_build: build.map(|row| contracts::GraphBuildView {
                build_id: row.0,
                status: row.1,
                shadow_label: row.2,
                drift_rate: row.3,
                entities_written: row.4,
                relationships_written: row.5,
                finished_at: row.6,
            }),
        })
    }

    /// 編集中の DRAFT を返す（無ければ作る）。
    ///
    /// 型を足すたびに公開版を書き換えると、途中の状態が全員に見えてしまう。
    /// 編集は DRAFT に閉じ込め、公開は明示的な操作にする。
    pub async fn ensure_ontology_draft(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        base_version_id: Option<Uuid>,
    ) -> Result<contracts::OntologyResponse, AppError> {
        self.require_ontology_write(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        if let Some(base) = base_version_id {
            if !self.store().ontology_version_exists(&mut tx, base).await? {
                return Err(AppError::Validation(format!(
                    "複製元の版がありません: {base}"
                )));
            }
        }
        if let (Some(base), Some((_, _, original))) =
            (base_version_id, self.store().ontology_draft(&mut tx).await?)
        {
            if Some(base) != original {
                return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
            }
        }
        let version = format!(
            "draft-{}-{}",
            Utc::now().format("%Y%m%d%H%M%S"),
            &Uuid::new_v4().simple().to_string()[..8]
        );
        let (id, label) = self
            .store()
            .create_ontology_draft(&mut tx, &version, base_version_id)
            .await?;
        // 複製元は store が決める（base 指定が無ければ公開版）ので、読み戻して返す。
        let based_on = self
            .store()
            .ontology_draft(&mut tx)
            .await?
            .and_then(|(_, _, based_on)| based_on);
        let (entity_types, relation_types) = self.store().ontology_types(&mut tx, id).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyResponse {
            draft_etag: Some(draft_tag(id, &entity_types, &relation_types)),
            id: Some(id),
            based_on,
            version: label,
            status: "DRAFT".into(),
            published_at: None,
            entity_types: serde_json::from_value(entity_types)
                .map_err(|error| AppError::Validation(error.to_string()))?,
            relation_types: serde_json::from_value(relation_types)
                .map_err(|error| AppError::Validation(error.to_string()))?,
        })
    }

    /// 版の一覧（基底を選ばせるため）。
    pub async fn ontology_versions(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<contracts::OntologyVersionListResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let rows = self.store().ontology_versions(&mut tx).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyVersionListResponse {
            items: rows
                .into_iter()
                .map(|row| contracts::OntologyVersionSummary {
                    id: row.id,
                    version: row.version,
                    status: row.status,
                    published_at: row.published_at,
                })
                .collect(),
        })
    }

    /// 編集中の DRAFT を読む（編集用。公開版とは別）。
    pub async fn ontology_draft(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<contracts::OntologyResponse, AppError> {
        self.require_graph_read(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        let Some((id, label, based_on)) = self.store().ontology_draft(&mut tx).await? else {
            return Err(AppError::NotFound(ErrorCode::NotFound));
        };
        let (entity_types, relation_types) = self.store().ontology_types(&mut tx, id).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyResponse {
            draft_etag: Some(draft_tag(id, &entity_types, &relation_types)),
            id: Some(id),
            based_on,
            version: label,
            status: "DRAFT".into(),
            published_at: None,
            entity_types: serde_json::from_value(entity_types)
                .map_err(|error| AppError::Validation(error.to_string()))?,
            relation_types: serde_json::from_value(relation_types)
                .map_err(|error| AppError::Validation(error.to_string()))?,
        })
    }

    /// 編集中の DRAFT を破棄する。公開版は変わらない。
    pub async fn discard_ontology_draft(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        expected: &str,
    ) -> Result<(), AppError> {
        self.require_ontology_write(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        self.check_draft_tag(&mut tx, expected).await?;
        let removed = self.store().discard_ontology_draft(&mut tx).await?;
        store::commit(tx).await?;
        if !removed {
            return Err(AppError::NotFound(ErrorCode::NotFound));
        }
        Ok(())
    }

    /// DRAFT に型を追加 / 更新する。
    pub async fn upsert_ontology_entity_type(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        mut entity_type: contracts::OntologyEntityType,
        expected: &str,
        create_only: Option<bool>,
    ) -> Result<contracts::OntologyResponse, AppError> {
        self.require_ontology_write(auth, project).await?;
        entity_type.name = entity_type.name.trim().to_owned();
        if matches!(
            entity_type.name.as_str(),
            "Document" | "Sheet" | "Section" | "Region" | "Table"
        ) {
            return Err(AppError::Validation(
                "文書構造の標準型は変更できません".into(),
            ));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        self.check_draft_tag(&mut tx, expected).await?;
        let Some((version_id, _label, _based_on)) = self.store().ontology_draft(&mut tx).await?
        else {
            return Err(AppError::Validation(
                "編集中の版がありません。先に DRAFT を作ってください".into(),
            ));
        };
        let (entity_json, _) = self.store().ontology_types(&mut tx, version_id).await?;
        let existing: Vec<contracts::OntologyEntityType> = serde_json::from_value(entity_json)
            .map_err(|error| AppError::Validation(error.to_string()))?;
        let prior = existing.iter().find(|row| row.name == entity_type.name);
        validate_type_operation(create_only, prior.is_some())?;
        if let (Some(false), Some(prior)) = (create_only, prior) {
            // Web の編集フォームにない属性は DB の値を保持する。
            entity_type.is_abstract = prior.is_abstract;
            entity_type.properties_schema = prior.properties_schema.clone();
        }
        validate_entity_type(&existing, &entity_type)?;
        self.store()
            .upsert_ontology_entity_type(
                &mut tx,
                version_id,
                &store::OntologyEntityTypeDraft {
                    name: entity_type.name.clone(),
                    display_name_ja: entity_type.display_name_ja.clone(),
                    parent_type: entity_type.parent_type.clone(),
                    is_abstract: entity_type.is_abstract,
                    properties_schema: entity_type.properties_schema.clone(),
                },
            )
            .await?;
        let (entity_json, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyResponse {
            draft_etag: Some(draft_tag(version_id, &entity_json, &relation_json)),
            id: Some(version_id),
            based_on: _based_on,
            version: _label,
            status: "DRAFT".into(),
            published_at: None,
            entity_types: serde_json::from_value(entity_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
            relation_types: serde_json::from_value(relation_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
        })
    }

    /// DRAFT から型を削除する。**参照されている型は消さない**（壊れた定義を残さない）。
    pub async fn delete_ontology_entity_type(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        name: &str,
        expected: &str,
    ) -> Result<contracts::OntologyResponse, AppError> {
        self.require_ontology_write(auth, project).await?;
        if matches!(name, "Document" | "Sheet" | "Section" | "Region" | "Table") {
            return Err(AppError::Validation(
                "文書構造の標準型は削除できません".into(),
            ));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        self.check_draft_tag(&mut tx, expected).await?;
        let Some((version_id, label, _based_on)) = self.store().ontology_draft(&mut tx).await?
        else {
            return Err(AppError::Validation(
                "編集中の版がありません。先に DRAFT を作ってください".into(),
            ));
        };
        let (entity_json, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        let existing: Vec<contracts::OntologyEntityType> = serde_json::from_value(entity_json)
            .map_err(|error| AppError::Validation(error.to_string()))?;
        let relations: Vec<contracts::OntologyRelationType> = serde_json::from_value(relation_json)
            .map_err(|error| AppError::Validation(error.to_string()))?;
        if !existing.iter().any(|item| item.name == name) {
            return Err(AppError::NotFound(ErrorCode::NotFound));
        }
        let child: Vec<&str> = existing
            .iter()
            .filter(|item| item.parent_type.as_deref() == Some(name))
            .map(|item| item.name.as_str())
            .collect();
        if !child.is_empty() {
            return Err(AppError::Validation(format!(
                "子型があるため削除できません: {}",
                child.join(", ")
            )));
        }
        let used: Vec<&str> = relations
            .iter()
            .filter(|relation| {
                relation.source_types.iter().any(|item| item == name)
                    || relation.target_types.iter().any(|item| item == name)
            })
            .map(|relation| relation.name.as_str())
            .collect();
        if !used.is_empty() {
            return Err(AppError::Validation(format!(
                "関係型が参照しているため削除できません: {}",
                used.join(", ")
            )));
        }
        self.store()
            .delete_ontology_entity_type(&mut tx, version_id, name)
            .await?;
        let (entity_json, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyResponse {
            draft_etag: Some(draft_tag(version_id, &entity_json, &relation_json)),
            id: Some(version_id),
            based_on: _based_on,
            version: label,
            status: "DRAFT".into(),
            published_at: None,
            entity_types: serde_json::from_value(entity_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
            relation_types: serde_json::from_value(relation_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
        })
    }

    /// DRAFT に関係型を追加 / 更新する。
    pub async fn upsert_ontology_relation_type(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        mut relation: contracts::OntologyRelationType,
        expected: &str,
        create_only: Option<bool>,
    ) -> Result<contracts::OntologyResponse, AppError> {
        self.require_ontology_write(auth, project).await?;
        relation.name = relation.name.trim().to_owned();
        if matches!(relation.name.as_str(), "CONTAINS" | "REFERENCES") {
            return Err(AppError::Validation(
                "文書構造の標準型は変更できません".into(),
            ));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        self.check_draft_tag(&mut tx, expected).await?;
        let Some((version_id, label, _based_on)) = self.store().ontology_draft(&mut tx).await?
        else {
            return Err(AppError::Validation(
                "編集中の版がありません。先に DRAFT を作ってください".into(),
            ));
        };
        let (entity_json, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        let entities: Vec<contracts::OntologyEntityType> = serde_json::from_value(entity_json)
            .map_err(|error| AppError::Validation(error.to_string()))?;
        let relations: Vec<contracts::OntologyRelationType> = serde_json::from_value(relation_json)
            .map_err(|error| AppError::Validation(error.to_string()))?;
        let prior = relations.iter().find(|row| row.name == relation.name);
        validate_type_operation(create_only, prior.is_some())?;
        if let (Some(false), Some(prior)) = (create_only, prior) {
            relation.is_transitive = prior.is_transitive;
            relation.properties_schema = prior.properties_schema.clone();
        }
        // 旧版の PUT は properties_schema を送らない。
        if relation.properties_schema.is_none() {
            relation.properties_schema = prior.and_then(|row| row.properties_schema.clone());
        }
        validate_relation_type(&entities, &relation)?;
        self.store()
            .upsert_ontology_relation_type(
                &mut tx,
                version_id,
                &store::OntologyRelationTypeDraft {
                    name: relation.name.clone(),
                    display_name_ja: relation.display_name_ja.clone(),
                    source_types: relation.source_types.clone(),
                    target_types: relation.target_types.clone(),
                    cardinality: relation.cardinality.clone(),
                    is_transitive: relation.is_transitive,
                    properties_schema: relation
                        .properties_schema
                        .unwrap_or_else(|| serde_json::json!({})),
                },
            )
            .await?;
        let (entity_json, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyResponse {
            draft_etag: Some(draft_tag(version_id, &entity_json, &relation_json)),
            id: Some(version_id),
            based_on: _based_on,
            version: label,
            status: "DRAFT".into(),
            published_at: None,
            entity_types: serde_json::from_value(entity_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
            relation_types: serde_json::from_value(relation_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
        })
    }

    /// DRAFT から関係型を削除する。
    pub async fn delete_ontology_relation_type(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        name: &str,
        expected: &str,
    ) -> Result<contracts::OntologyResponse, AppError> {
        self.require_ontology_write(auth, project).await?;
        if matches!(name, "CONTAINS" | "REFERENCES") {
            return Err(AppError::Validation(
                "文書構造の標準型は削除できません".into(),
            ));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        self.check_draft_tag(&mut tx, expected).await?;
        let Some((version_id, label, _based_on)) = self.store().ontology_draft(&mut tx).await?
        else {
            return Err(AppError::Validation(
                "編集中の版がありません。先に DRAFT を作ってください".into(),
            ));
        };
        let (_, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        let relations: Vec<contracts::OntologyRelationType> = serde_json::from_value(relation_json)
            .map_err(|error| AppError::Validation(error.to_string()))?;
        if !relations.iter().any(|item| item.name == name) {
            return Err(AppError::NotFound(ErrorCode::NotFound));
        }
        self.store()
            .delete_ontology_relation_type(&mut tx, version_id, name)
            .await?;
        let (entity_json, relation_json) = self.store().ontology_types(&mut tx, version_id).await?;
        store::commit(tx).await?;
        Ok(contracts::OntologyResponse {
            draft_etag: Some(draft_tag(version_id, &entity_json, &relation_json)),
            id: Some(version_id),
            based_on: _based_on,
            version: label,
            status: "DRAFT".into(),
            published_at: None,
            entity_types: serde_json::from_value(entity_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
            relation_types: serde_json::from_value(relation_json)
                .map_err(|error| AppError::Validation(error.to_string()))?,
        })
    }

    async fn require_ontology_write(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<(), AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        if !Permission::OntologyPublish.access_for(role).can_write() {
            return Err(AppError::Forbidden("ontology:publish がありません".into()));
        }
        Ok(())
    }

    pub async fn graph_publish_ontology(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        version: &str,
        draft: bool,
        expected: &str,
    ) -> Result<contracts::PublishOntologyResponse, AppError> {
        self.require_ontology_write(auth, project).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_ontology(&mut tx).await?;
        if draft {
            self.check_draft_tag(&mut tx, expected).await?;
        }
        let current = self.store().ontology_draft(&mut tx).await?;
        let (id, label) = if draft {
            let (id, label, _) =
                current.ok_or_else(|| AppError::Validation("編集中の版がありません".into()))?;
            let requested = version.trim();
            if requested.is_empty() || requested == label {
                (id, label)
            } else {
                if requested.chars().count() > 40
                    || self
                        .store()
                        .ontology_label_exists(&mut tx, requested)
                        .await?
                {
                    return Err(AppError::Validation(
                        "公開版名は未使用の 1〜40 文字で指定してください".into(),
                    ));
                }
                self.store()
                    .rename_ontology_draft(&mut tx, id, requested)
                    .await?;
                (id, requested.to_string())
            }
        } else {
            if current.is_some() {
                return Err(AppError::Validation(
                    "下書きを先に公開するか破棄してください".into(),
                ));
            }
            let version = version.trim();
            if version.is_empty() || version.chars().count() > 40 {
                return Err(AppError::Validation("version は 1〜40 文字です".into()));
            }
            if self.store().ontology_label_exists(&mut tx, version).await? {
                return Err(AppError::Validation("同じ版名が既にあります".into()));
            }
            self.store()
                .create_ontology_draft(&mut tx, version, None)
                .await?
        };
        let (entities, relations) = self.store().ontology_types(&mut tx, id).await?;
        self.store()
            .promote_ontology_draft(&mut tx, id, auth.user_id.0)
            .await?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "graph.ontology.publish".into(),
                    target_type: Some("ontology_version".into()),
                    target_id: Some(id.to_string()),
                    result: "SUCCESS".into(),
                    input_digest: None,
                    detail: serde_json::json!({"version": label, "draft": draft}),
                    trace_id: None,
                },
            )
            .await?;
        store::commit(tx).await?;
        Ok(contracts::PublishOntologyResponse {
            version: label,
            status: "PUBLISHED".into(),
            entity_types: entities.as_array().map_or(0, Vec::len) as i64,
            relation_types: relations.as_array().map_or(0, Vec::len) as i64,
        })
    }

    pub async fn graph_rebuild(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<contracts::GraphRebuildResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        if !Permission::ProviderManage.access_for(role).can_write() {
            return Err(AppError::Forbidden("provider:manage がありません".into()));
        }
        self.run_graph_rebuild(project, None).await
    }

    pub async fn enqueue_graph_rebuild(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        trace: String,
    ) -> Result<contracts::IdempotentJob, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        if !Permission::ProviderManage.writable_by(role) {
            return Err(AppError::Forbidden("provider:manage がありません".into()));
        }
        if self.store().projection_mode() != contracts::GraphProjectionMode::Live {
            return Err(AppError::CapabilityUnsupported(
                "Neo4j 投影は停止中です。PostgreSQL の文書構造は引き続き参照できます".into(),
            ));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .lock_import_key(&mut tx, project.0, "graph:rebuild")
            .await?;
        if let Some((id, status)) = self.store().active_graph_rebuild(&mut tx).await? {
            store::commit(tx).await?;
            return Ok(contracts::IdempotentJob {
                job_id: domain::JobId(id),
                status: contracts::JobStatus::parse(&status)
                    .unwrap_or(contracts::JobStatus::Queued),
                created: false,
            });
        }
        let job = self
            .store()
            .enqueue_job(
                &mut tx,
                &store::NewJob {
                    project_id: project.0,
                    kind: "GRAPH_REBUILD".into(),
                    idempotency_key: format!("graph-rebuild:{}", Uuid::new_v4()),
                    input: serde_json::json!({"project_id":project,"requested_by":auth.user_id}),
                },
            )
            .await?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "graph.rebuild".into(),
                    target_type: Some("job".into()),
                    target_id: Some(job.job.id.to_string()),
                    input_digest: None,
                    result: "QUEUED".into(),
                    detail: serde_json::json!({"job_id":job.job.id}),
                    trace_id: Some(trace),
                },
            )
            .await?;
        store::commit(tx).await?;
        Ok(contracts::IdempotentJob {
            job_id: domain::JobId(job.job.id),
            status: contracts::JobStatus::Queued,
            created: job.created,
        })
    }

    pub async fn process_graph_rebuild(&self, job: &store::JobRow) -> Result<(), AppError> {
        let project = ProjectId(job.project_id);
        if job.kind != "GRAPH_REBUILD" || job.input["project_id"] != serde_json::json!(project) {
            return Err(AppError::Validation("再構築対象が不正です".into()));
        }
        let result = self.run_graph_rebuild(project, Some(job.claim())).await?;
        if result.status == "ABORTED" {
            self.finish_job(project,job.claim(),contracts::JobStatus::Cancelled,vec![],
                serde_json::json!({"phase":"CANCELLED","build_id":result.build_id,"entities":result.entities,"relationships":result.relationships,
                    "files_done":result.entities+result.relationships,"files_total":result.previous_entities+result.previous_relationships})).await?;
        }
        Ok(())
    }

    async fn run_graph_rebuild(
        &self,
        project: ProjectId,
        claim: Option<crate::job::JobClaim>,
    ) -> Result<contracts::GraphRebuildResponse, AppError> {
        let projector = neo4j_projector(self.store().projection_mode()).ok_or_else(|| {
            AppError::CapabilityUnsupported("Neo4j projector が設定されていません".into())
        })?;
        projector
            .ensure_schema()
            .await
            .map_err(|e| AppError::Validation(e.to_string()))?;
        let mut guard = self.store().begin_scoped(project).await?;
        if !self
            .store()
            .try_projection_lock(&mut guard, project.0)
            .await?
        {
            return Err(AppError::Validation(
                "このプロジェクトは投影中です。完了後に再試行してください".into(),
            ));
        }
        let mut snapshot = self.store().begin_graph_snapshot(project).await?;
        let gap = self
            .store()
            .projection_gap(&mut snapshot, project.0)
            .await?;
        let base_seq = self
            .store()
            .graph_outbox_head_seq(&mut snapshot, project.0)
            .await?;
        let (pg_nodes, pg_relationships) = self
            .store()
            .graph_project_counts(&mut snapshot, project.0)
            .await?;
        let build_id = Uuid::new_v4();
        let shadow_label = format!("Entity__{}", build_id.simple());
        let old_label = format!("Entity__old_{}", build_id.simple());
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .create_projection_build(&mut tx, build_id, project.0, &shadow_label, base_seq)
            .await?;
        store::commit(tx).await?;

        let mut entity_count = 0i64;
        let mut relationship_count = 0i64;
        let mut observed_drift = None;
        let aborted = |entities, relationships| contracts::GraphRebuildResponse {
            entities,
            relationships,
            build_id,
            status: "ABORTED".into(),
            drift_rate: 0.0,
            previous_entities: pg_nodes,
            previous_relationships: pg_relationships,
        };
        let result: Result<contracts::GraphRebuildResponse, AppError> = async {
            let batch = std::env::var("GRAPH_REBUILD_BATCH")
                .ok()
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(1_000)
                .clamp(1, 5_000);
            let delay_ms = std::env::var("GRAPH_REBUILD_STEP_DELAY_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);

            let mut after_id = Uuid::nil();
            loop {
                if let Some(c)=claim {
                    if self.job_cancel_requested(project,c).await?{
                        return Ok(aborted(entity_count,relationship_count));
                    }
                    self.mark_job_progress(project,c,"PROJECTION",entity_count+relationship_count,pg_nodes+pg_relationships,0).await?;
                }
                if self.rebuild_aborted(project, build_id).await? {
                    return Ok(aborted(entity_count, relationship_count));
                }
                let page = self
                    .store()
                    .graph_entities_page(&mut snapshot, project.0, after_id, batch)
                    .await?;
                if page.is_empty() {
                    break;
                }
                let rows = page
                    .iter()
                    .map(|entity| engine_graph::EntityProjection {
                        entity_id: entity.id,
                        uid: format!("{}:{}", project.0, entity.id),
                        project_id: project.0,
                        entity_type: entity.entity_type.clone(),
                        natural_key: entity.natural_key.clone(),
                        name: entity.name.clone(),
                        qualified_name: entity.qualified_name.clone(),
                        revision: entity.revision.clone(),
                        resolution: entity.resolution.clone(),
                        seq: entity.projection_seq,
                    })
                    .collect::<Vec<_>>();
                projector
                    .apply_entities_as(&shadow_label, &rows)
                    .await
                    .map_err(|e| AppError::Validation(e.to_string()))?;
                entity_count += page.len() as i64;
                after_id = page.last().map(|entity| entity.id).unwrap_or(after_id);
                if delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
            }

            after_id = Uuid::nil();
            loop {
                if let Some(c)=claim {
                    if self.job_cancel_requested(project,c).await?{
                        return Ok(aborted(entity_count,relationship_count));
                    }
                    self.mark_job_progress(project,c,"PROJECTION",entity_count+relationship_count,pg_nodes+pg_relationships,0).await?;
                }
                if self.rebuild_aborted(project, build_id).await? {
                    return Ok(aborted(entity_count, relationship_count));
                }
                let page = self
                    .store()
                    .graph_relationships_page(&mut snapshot, project.0, after_id, batch)
                    .await?;
                if page.is_empty() {
                    break;
                }
                let mut by_type: BTreeMap<String, Vec<engine_graph::RelationshipProjection>> =
                    BTreeMap::new();
                for relationship in &page {
                    by_type
                        .entry(relationship.rel_type.clone())
                        .or_default()
                        .push(engine_graph::RelationshipProjection {
                            rel_id: relationship.id,
                            src_uid: format!("{}:{}", project.0, relationship.src_id),
                            dst_uid: format!("{}:{}", project.0, relationship.dst_id),
                            project_id: project.0,
                            resolution: relationship.resolution.clone(),
                            confidence: relationship.confidence,
                            revision: relationship.revision.clone(),
                            seq: relationship.projection_seq,
                        });
                }
                for (rel_type, rows) in by_type {
                    projector
                        .apply_relationships_as(&shadow_label, &rel_type, &rows)
                        .await
                        .map_err(|e| AppError::Validation(e.to_string()))?;
                }
                relationship_count += page.len() as i64;
                after_id = page
                    .last()
                    .map(|relationship| relationship.id)
                    .unwrap_or(after_id);
                if delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
            }

            store::commit(snapshot).await?;
            let mut tx = self.store().begin_scoped(project).await?;
            if !self
                .store()
                .update_projection_build(
                    &mut tx,
                    build_id,
                    "VERIFYING",
                    entity_count,
                    relationship_count,
                    None,
                )
                .await?
            {
                return Ok(aborted(entity_count, relationship_count));
            }
            store::commit(tx).await?;
            let expected = (pg_nodes, pg_relationships);
            let project_key = project.0.to_string();
            let shadow = projector
                .count_label(&project_key, &shadow_label)
                .await
                .map_err(|e| AppError::Validation(e.to_string()))?;
            let drift_rate = graph_drift(expected, shadow);
            observed_drift = Some(drift_rate);
            // 切替直前に公開と競合させない。取消は READY の行ロックを待ち、
            // 先に ABORTED が確定した場合には一切切り替えない。
            let mut tx = self.store().begin_scoped(project).await?;
            // The cancellation decision, publication and terminal receipt serialize on one claim.
            if let Some(c)=claim{
                if self.store().lock_job_claim(&mut tx,c).await?{
                    return Ok(aborted(entity_count,relationship_count));
                }
            }
            self.store()
                .lock_index_publication(&mut tx, project.0)
                .await?;
            if !self
                .store()
                .update_projection_build(
                    &mut tx,
                    build_id,
                    "READY",
                    entity_count,
                    relationship_count,
                    observed_drift,
                )
                .await?
            {
                return Ok(aborted(entity_count, relationship_count));
            }
            if shadow != expected
                || self.store().projection_gap(&mut tx, project.0).await? != gap
                || self
                    .store()
                    .graph_outbox_head_seq(&mut tx, project.0)
                    .await?
                    != base_seq
                || self
                    .store()
                    .graph_project_counts(&mut tx, project.0)
                    .await?
                    != expected
            {
                return Err(AppError::Validation("構築中に正本が更新されたか、検証件数が一致しません。旧投影を維持しました。再試行してください".into()));
            }
            projector
                .switch_label(&project_key, &shadow_label, &old_label, expected)
                .await
                .map_err(|e| AppError::Validation(e.to_string()))?;
            let live = projector
                .count_label(&project_key, "Entity")
                .await
                .map_err(|e| AppError::Validation(e.to_string()))?;
            if live != expected {
                observed_drift = Some(graph_drift(expected, live));
                return Err(AppError::Validation(format!(
                    "切替後の件数が一致しません。旧投影 {old_label} を保持しています"
                )));
            }
            if !self
                .store()
                .update_projection_build(
                    &mut tx,
                    build_id,
                    "SWITCHED",
                    entity_count,
                    relationship_count,
                    observed_drift,
                )
                .await?
            {
                return Err(AppError::Validation("投影状態を確定できません".into()));
            }
            if let Some(generation) = gap {
                if !self.store().acknowledge_projection_rebuild(&mut tx, project.0, build_id, generation).await? {
                    return Err(AppError::Validation("再構築中に未投影の更新が発生しました。再実行してください".into()));
                }
            }
            if let Some(c)=claim{
                self.finish_claim_in(&mut tx,c,contracts::JobStatus::Succeeded,vec![],
                    serde_json::json!({"phase":"SWITCHED","build_id":build_id,"entities":entity_count,"relationships":relationship_count,
                       "files_done":entity_count+relationship_count,"files_total":pg_nodes+pg_relationships})).await?;
            }
            store::commit(tx).await?;
            // 更新は通常の Outbox でのみ反映。再構築中に別経路で再生しない。
            let _ = projector.delete_label(&project_key, &old_label).await;
            Ok(contracts::GraphRebuildResponse {
                entities: entity_count,
                relationships: relationship_count,
                build_id,
                status: "SWITCHED".into(),
                drift_rate,
                previous_entities: pg_nodes,
                previous_relationships: pg_relationships,
            })
        }.await;
        if !matches!(&result, Ok(r) if r.status == "SWITCHED") {
            let _ = projector
                .delete_label(&project.0.to_string(), &shadow_label)
                .await;
            let mut tx = self.store().begin_scoped(project).await?;
            self.store()
                .update_projection_build(
                    &mut tx,
                    build_id,
                    if matches!(&result,Ok(r) if r.status=="ABORTED") {
                        "ABORTED"
                    } else {
                        "FAILED"
                    },
                    entity_count,
                    relationship_count,
                    observed_drift,
                )
                .await?;
            store::commit(tx).await?;
        }
        store::commit(guard).await?;
        result
    }

    async fn rebuild_aborted(&self, project: ProjectId, build_id: Uuid) -> Result<bool, AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        let status = self
            .store()
            .projection_build_status(&mut tx, build_id)
            .await?;
        store::commit(tx).await?;
        Ok(!matches!(status.as_deref(), Some("BUILDING" | "VERIFYING")))
    }

    pub async fn graph_abort_rebuild(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<contracts::GraphRebuildAbortResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        if !Permission::ProviderManage.access_for(role).can_write() {
            return Err(AppError::Forbidden("provider:manage がありません".into()));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let aborted = self
            .store()
            .abort_projection_build(&mut tx, project.0)
            .await?;
        store::commit(tx).await?;
        let build_id = aborted.as_ref().map(|(id, _)| *id);
        let mut shadow_deleted = false;
        if let Some((_, label)) = &aborted {
            if let Some(projector) = neo4j_projector(self.store().projection_mode()) {
                projector
                    .delete_label(&project.0.to_string(), label)
                    .await
                    .map_err(|e| AppError::Validation(e.to_string()))?;
                shadow_deleted = true;
            }
        }
        Ok(contracts::GraphRebuildAbortResponse {
            build_id,
            status: if aborted.is_some() { "ABORTED" } else { "NOOP" }.into(),
            shadow_deleted,
        })
    }

    pub async fn detect_graph_drift(
        &self,
        project: ProjectId,
    ) -> Result<contracts::GraphDriftView, AppError> {
        let projector = neo4j_projector(self.store().projection_mode()).ok_or_else(|| {
            AppError::CapabilityUnsupported("Neo4j projector が設定されていません".into())
        })?;
        let mut tx = self.store().begin_graph_snapshot(project).await?;
        let rebuild_required = self
            .store()
            .projection_gap(&mut tx, project.0)
            .await?
            .is_some();
        let (pg_nodes, pg_relationships) = self
            .store()
            .graph_project_counts(&mut tx, project.0)
            .await?;
        store::commit(tx).await?;
        let (neo4j_nodes, neo4j_relationships) = projector
            .count_project(&project.0.to_string())
            .await
            .map_err(|e| AppError::Validation(e.to_string()))?;
        let drift_rate = graph_drift(
            (pg_nodes, pg_relationships),
            (neo4j_nodes, neo4j_relationships),
        );
        let degraded = rebuild_required || drift_rate > 0.0;
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .insert_projection_drift(
                &mut tx,
                &store::NewProjectionDrift {
                    project_id: project.0,
                    pg_nodes,
                    pg_relationships,
                    neo4j_nodes,
                    neo4j_relationships,
                    drift_rate,
                    degraded,
                },
            )
            .await?;
        if degraded {
            self.store()
                .append_audit(
                    &mut tx,
                    &store::AuditDraft {
                        project_id: Some(project.0),
                        actor_type: "SYSTEM".into(),
                        actor_id: "graph-drift".into(),
                        action: "graph.drift.detected".into(),
                        target_type: Some("graph_meta.projection_state".into()),
                        target_id: Some(project.0.to_string()),
                        input_digest: None,
                        result: "DEGRADED".into(),
                        detail: serde_json::json!({
                            "pg_nodes": pg_nodes,
                            "pg_relationships": pg_relationships,
                            "neo4j_nodes": neo4j_nodes,
                            "neo4j_relationships": neo4j_relationships,
                            "drift_rate": drift_rate,
                        }),
                        trace_id: None,
                    },
                )
                .await?;
        }
        store::commit(tx).await?;
        Ok(contracts::GraphDriftView {
            checked_at: chrono::Utc::now(),
            pg_nodes,
            pg_relationships,
            neo4j_nodes,
            neo4j_relationships,
            drift_rate,
            degraded,
        })
    }

    async fn require_graph_read(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<(), AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        if !Permission::Search.access_for(role).can_read() {
            return Err(AppError::Forbidden("knowledge:read がありません".into()));
        }
        Ok(())
    }
}

fn draft_tag(id: Uuid, entities: &serde_json::Value, relations: &serde_json::Value) -> String {
    let bytes = serde_json::json!([id, entities, relations]).to_string();
    format!(r#""{}""#, engine_rag::sha256_hex(bytes.as_bytes()))
}

#[test]
fn draft_tag_tracks_both_identity_and_complete_reviewed_content() {
    let id = Uuid::new_v4();
    let empty = serde_json::json!([]);
    let changed = serde_json::json!([{"name":"Updated"}]);
    let tag = draft_tag(id, &empty, &empty);
    assert_eq!(tag, draft_tag(id, &empty, &empty));
    assert_ne!(tag, draft_tag(Uuid::new_v4(), &empty, &empty));
    assert_ne!(tag, draft_tag(id, &changed, &empty));
    assert_ne!(tag, draft_tag(id, &empty, &changed));
}

fn graph_drift(pg: (i64, i64), neo: (i64, i64)) -> f64 {
    let total = pg.0.max(neo.0) as f64 + pg.1.max(neo.1) as f64;
    (pg.0.abs_diff(neo.0) as f64 + pg.1.abs_diff(neo.1) as f64) / total.max(1.0)
}

fn entity(row: store::GraphEntityRow) -> GraphEntity {
    GraphEntity {
        id: row.id,
        entity_type: row.entity_type,
        name: row.name,
        qualified_name: row.qualified_name,
        revision: row.revision,
        resolution: row.resolution,
        properties: row.properties,
    }
}

fn edge(row: store::GraphEdgeRow) -> GraphEdge {
    GraphEdge {
        src_id: row.src_id,
        dst_id: row.dst_id,
        rel_type: row.rel_type,
        resolution: row.resolution,
        confidence: row.confidence,
        revision: row.revision,
    }
}

async fn neo4j_counts(
    mode: contracts::GraphProjectionMode,
    project_id: Uuid,
) -> Option<(i64, i64)> {
    let projector = neo4j_projector(mode)?;
    projector.count_project(&project_id.to_string()).await.ok()
}

fn neo4j_projector(mode: contracts::GraphProjectionMode) -> Option<engine_graph::Neo4jProjector> {
    if mode != contracts::GraphProjectionMode::Live {
        return None;
    }
    let uri = std::env::var("NEO4J_URI").unwrap_or_else(|_| "bolt://localhost:7687".to_string());
    let user = std::env::var("NEO4J_USER").unwrap_or_else(|_| "neo4j".to_string());
    let password = std::env::var("NEO4J_PASSWORD")
        .ok()
        .filter(|v| !v.is_empty())?;
    let database = std::env::var("NEO4J_DATABASE").unwrap_or_else(|_| "neo4j".to_string());
    engine_graph::Neo4jProjector::new(&uri, &user, &password, &database).ok()
}

// None preserves the original PUT upsert contract. The form always declares
// add vs. edit so an accidental duplicate can never replace an existing type.
fn validate_type_operation(create_only: Option<bool>, exists: bool) -> Result<(), AppError> {
    match (create_only, exists) {
        (Some(true), true) => Err(AppError::Validation(
            "同名の型があります。編集を選んでください".into(),
        )),
        (Some(false), false) => Err(AppError::NotFound(ErrorCode::NotFound)),
        _ => Ok(()),
    }
}

/// 型 1 件の妥当性。**壊れた型を公開するとグラフ全体が読めなくなる**ので、
/// 名前・親の存在・親子の循環・スキーマの形をここで止める。
fn validate_entity_type(
    existing: &[contracts::OntologyEntityType],
    entity_type: &contracts::OntologyEntityType,
) -> Result<(), AppError> {
    let name = entity_type.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::Validation("name は 1〜64 文字です".into()));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap_or('a');
    if !first.is_ascii_uppercase() {
        return Err(AppError::Validation(
            "name は大文字で始めてください（例: Screen）".into(),
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(AppError::Validation(
            "name は英数字と _ だけにしてください".into(),
        ));
    }
    let display = entity_type.display_name_ja.trim();
    if display.is_empty() || display.chars().count() > 80 {
        return Err(AppError::Validation(
            "display_name_ja は 1〜80 文字です".into(),
        ));
    }
    if !entity_type.properties_schema.is_object() {
        return Err(AppError::Validation(
            "properties_schema はオブジェクトで指定してください".into(),
        ));
    }
    if let Some(parent) = &entity_type.parent_type {
        if parent == name {
            return Err(AppError::Validation("自分自身を親にはできません".into()));
        }
        if !existing.iter().any(|item| &item.name == parent) {
            return Err(AppError::Validation(format!("親型がありません: {parent}")));
        }
        // 親をたどって循環していないか（既存 + 今回の変更を反映した鎖で見る）。
        let mut current = parent.clone();
        let mut guard = 0;
        while let Some(next) = existing
            .iter()
            .find(|item| item.name == current && item.name != name)
            .and_then(|item| item.parent_type.clone())
        {
            if next == name {
                return Err(AppError::Validation(format!(
                    "親子が循環します: {name} → {parent} → … → {name}"
                )));
            }
            current = next;
            guard += 1;
            if guard > 64 {
                return Err(AppError::Validation("親型の階層が深すぎます".into()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod ontology_tests {
    use super::*;
    use contracts::OntologyEntityType;

    fn ty(name: &str, parent: Option<&str>) -> OntologyEntityType {
        OntologyEntityType {
            name: name.into(),
            display_name_ja: format!("{name} の表示名"),
            parent_type: parent.map(str::to_owned),
            is_abstract: false,
            properties_schema: serde_json::json!({}),
        }
    }

    #[test]
    fn accepts_new_type_with_existing_parent() {
        let existing = vec![ty("Artifact", None), ty("Screen", Some("Artifact"))];
        assert!(validate_entity_type(&existing, &ty("Dialog", Some("Screen"))).is_ok());
    }

    #[test]
    fn rejects_missing_parent() {
        // 親が無いと階層が宙に浮く。公開後に気付くのが一番高くつく。
        let existing = vec![ty("Artifact", None)];
        let error = validate_entity_type(&existing, &ty("Dialog", Some("Ghost")))
            .expect_err("未知の親は弾く");
        assert!(format!("{error:?}").contains("親型がありません"));
    }

    #[test]
    fn rejects_parent_cycle() {
        let existing = vec![ty("A", None), ty("B", Some("A")), ty("C", Some("B"))];
        // C の親を A にすると A → … の鎖が C に戻る。
        let error = validate_entity_type(&existing, &ty("A", Some("C"))).expect_err("循環は弾く");
        assert!(format!("{error:?}").contains("循環"));
    }

    #[test]
    fn rejects_bad_names_and_schema() {
        let existing = vec![ty("Artifact", None)];
        assert!(validate_entity_type(&existing, &ty("screen", None)).is_err());
        assert!(validate_entity_type(&existing, &ty("Screen-Type", None)).is_err());
        let mut broken = ty("Screen", None);
        broken.properties_schema = serde_json::json!([]);
        assert!(validate_entity_type(&existing, &broken).is_err());
        let mut empty = ty("Screen", None);
        empty.display_name_ja = "  ".into();
        assert!(validate_entity_type(&existing, &empty).is_err());
    }

    #[test]
    fn rejects_self_parent() {
        let existing = vec![ty("Artifact", None)];
        assert!(validate_entity_type(&existing, &ty("Artifact", Some("Artifact"))).is_err());
    }
}

/// 関係型 1 件の妥当性。
///
/// 端点の型が無い関係を許すと、グラフの辺が存在しない型を指す。
/// `*` は「任意の型」を表す既存データの書き方なので許可する。
fn validate_relation_type(
    entities: &[contracts::OntologyEntityType],
    relation: &contracts::OntologyRelationType,
) -> Result<(), AppError> {
    let name = relation.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::Validation("name は 1〜64 文字です".into()));
    }
    let mut chars = name.chars();
    if !chars.next().unwrap_or('a').is_ascii_uppercase() {
        return Err(AppError::Validation(
            "name は大文字で始めてください（例: REFERENCES）".into(),
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(AppError::Validation(
            "name は英数字と _ だけにしてください".into(),
        ));
    }
    if relation
        .properties_schema
        .as_ref()
        .is_some_and(|schema| !schema.is_object())
    {
        return Err(AppError::Validation(
            "properties_schema はオブジェクトで指定してください".into(),
        ));
    }
    let display = relation.display_name_ja.trim();
    if display.is_empty() || display.chars().count() > 80 {
        return Err(AppError::Validation(
            "display_name_ja は 1〜80 文字です".into(),
        ));
    }
    if !matches!(relation.cardinality.as_str(), "1:1" | "1:N" | "N:1" | "N:M") {
        return Err(AppError::Validation(format!(
            "cardinality は 1:1 / 1:N / N:1 / N:M のいずれかです: {}",
            relation.cardinality
        )));
    }
    for (label, types) in [
        ("source_types", &relation.source_types),
        ("target_types", &relation.target_types),
    ] {
        if types.is_empty() {
            return Err(AppError::Validation(format!("{label} が空です")));
        }
        for item in types {
            if item == "*" {
                continue;
            }
            if !entities.iter().any(|entity| &entity.name == item) {
                return Err(AppError::Validation(format!(
                    "{label} に存在しない型があります: {item}"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod relation_tests {
    use super::*;
    use contracts::{OntologyEntityType, OntologyRelationType};

    fn entity(name: &str) -> OntologyEntityType {
        OntologyEntityType {
            name: name.into(),
            display_name_ja: format!("{name} の表示名"),
            parent_type: None,
            is_abstract: false,
            properties_schema: serde_json::json!({}),
        }
    }

    fn relation(name: &str, source: &[&str], target: &[&str]) -> OntologyRelationType {
        OntologyRelationType {
            name: name.into(),
            display_name_ja: format!("{name} の表示名"),
            source_types: source.iter().map(|s| s.to_string()).collect(),
            target_types: target.iter().map(|s| s.to_string()).collect(),
            cardinality: "N:M".into(),
            is_transitive: false,
            properties_schema: None,
        }
    }

    #[test]
    fn add_and_edit_are_distinct_and_legacy_put_remains_compatible() {
        assert!(validate_type_operation(Some(true), true).is_err());
        assert!(validate_type_operation(Some(true), false).is_ok());
        assert!(validate_type_operation(Some(false), true).is_ok());
        assert!(validate_type_operation(Some(false), false).is_err());
        assert!(validate_type_operation(None, true).is_ok());
        let mut rel = relation("HAS_FIELD", &["*"], &["*"]);
        rel.properties_schema = Some(serde_json::json!([]));
        assert!(validate_relation_type(&[], &rel).is_err());
    }

    #[test]
    fn accepts_relation_between_existing_types() {
        let entities = vec![entity("Screen"), entity("Field")];
        assert!(
            validate_relation_type(&entities, &relation("HAS_FIELD", &["Screen"], &["Field"]))
                .is_ok()
        );
        // `*` は既存データの「任意」表記。
        assert!(validate_relation_type(&entities, &relation("CONTAINS", &["*"], &["*"])).is_ok());
    }

    #[test]
    fn rejects_unknown_endpoint_type() {
        let entities = vec![entity("Screen")];
        let error =
            validate_relation_type(&entities, &relation("HAS_FIELD", &["Screen"], &["Ghost"]))
                .expect_err("未知の端点は弾く");
        assert!(format!("{error:?}").contains("存在しない型"));
    }

    #[test]
    fn rejects_bad_cardinality_and_empty_endpoints() {
        let entities = vec![entity("Screen")];
        let mut bad = relation("HAS_FIELD", &["Screen"], &["Screen"]);
        bad.cardinality = "many".into();
        assert!(validate_relation_type(&entities, &bad).is_err());

        let empty = relation("HAS_FIELD", &[], &["Screen"]);
        assert!(validate_relation_type(&entities, &empty).is_err());
    }

    #[test]
    fn rejects_bad_relation_names() {
        let entities = vec![entity("Screen")];
        assert!(validate_relation_type(
            &entities,
            &relation("has_field", &["Screen"], &["Screen"])
        )
        .is_err());
        assert!(validate_relation_type(
            &entities,
            &relation("HAS-FIELD", &["Screen"], &["Screen"])
        )
        .is_err());
    }
}

#[test]
fn drift_accounts_for_missing_edges_and_empty_graphs() {
    assert_eq!(graph_drift((0, 0), (0, 0)), 0.0);
    assert_eq!(graph_drift((0, 0), (2, 1)), 1.0);
    assert_eq!(graph_drift((9_000, 1_000), (9_000, 999)), 0.0001);
    assert_eq!(graph_drift((1, 1), (2, 0)), 2.0 / 3.0);
}
