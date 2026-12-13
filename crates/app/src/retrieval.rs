//! Retrieval Engine のオーケストレーション（Phase 2）。
//!
//! 方針: **既存の `knowledge::search` をそのまま呼ぶ**。検索の意味論を変えないため。
//! ここが担うのは「戦略の決定」「コンテキストの組み立て」「痕跡の記録」だけ。
//! グラフ拡張と階層拡張は Phase 3 / 4 で、この関数の中に段として足す。

use std::collections::{HashMap, HashSet};

use contracts::{
    ContextBlock, ErrorCode, RawScore, RelationPath, RetrievalRequest, RetrievalResponse,
    RetrievalRunListResponse, RetrievalRunSummary, RetrievalStage, RetrievalStats,
    RetrievalStrategy, RetrievedChunk, SearchFilters, SearchMode, SearchRequest, SearchResponse,
    SourceDocument,
};
use domain::{ChunkId, DocumentId, EvidenceId, ProjectId, RevisionId};
use uuid::Uuid;

use crate::auth::Authenticated;
use crate::error::AppError;
use crate::knowledge::to_store_search_filter;
use crate::App;
use domain::Permission;

fn explicit_filters(req: &RetrievalRequest) -> Result<SearchFilters, AppError> {
    let mut filters = req.filters.clone();
    if filters.doc_types.is_empty() {
        filters.doc_types.clone_from(&req.document_types);
    } else if !req.document_types.is_empty()
        && (filters
            .doc_types
            .iter()
            .any(|d| !req.document_types.contains(d))
            || req
                .document_types
                .iter()
                .any(|d| !filters.doc_types.contains(d)))
    {
        return Err(AppError::Validation(
            "文書種別が重複指定され、条件が異なります".into(),
        ));
    }
    if let [domain] = req.business_function_ids.as_slice() {
        if domain.trim().is_empty()
            || filters
                .business_domain
                .as_ref()
                .is_some_and(|d| d != domain)
        {
            return Err(AppError::Validation(
                "業務領域を一つ指定してください".into(),
            ));
        }
        filters.business_domain = Some(domain.clone());
    } else if !req.business_function_ids.is_empty() {
        return Err(AppError::Validation(
            "複数の業務領域は指定できません。領域ごとに検索してください".into(),
        ));
    }
    Ok(filters)
}

#[cfg(test)]
#[test]
fn scope_only_uses_explicit_values() {
    let mut req: RetrievalRequest =
        serde_json::from_value(serde_json::json!({"query":"詳細設計を参照"})).unwrap();
    assert!(explicit_filters(&req).unwrap().doc_types.is_empty());
    req.document_types.push(contracts::DocType::BasicDesign);
    assert_eq!(
        explicit_filters(&req).unwrap().doc_types,
        req.document_types
    );
    req.business_function_ids = vec!["A".into(), "B".into()];
    assert!(explicit_filters(&req).is_err());
    req.business_function_ids.pop();
    assert_eq!(
        explicit_filters(&req).unwrap().business_domain.as_deref(),
        Some("A")
    );
    req.filters.business_domain = Some("B".into());
    assert!(explicit_filters(&req).is_err());
}

impl App {
    /// 統一检索入口。
    pub async fn retrieval_query(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        req: RetrievalRequest,
    ) -> Result<RetrievalResponse, AppError> {
        self.retrieval_query_with_search_response(auth, project, req)
            .await
            .map(|(response, _)| response)
    }

    pub(crate) async fn retrieval_query_with_search_response(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        req: RetrievalRequest,
    ) -> Result<(RetrievalResponse, SearchResponse), AppError> {
        let started = std::time::Instant::now();
        let query = req.query.trim().to_string();
        if query.is_empty() || query.chars().count() > 2000 {
            return Err(AppError::Validation("query は 1〜2000 文字です".into()));
        }
        if req.top_k < 1 || req.top_k > 100 {
            return Err(AppError::Validation("top_k は 1〜100 です".into()));
        }

        let mut degraded: Vec<String> = Vec::new();

        // ── 戦略の決定（指定が無ければ規則）
        let (strategy, strategy_reason) = match req.strategy {
            Some(strategy) => (strategy, "呼び出し側が指定".to_string()),
            None => {
                let choice = engine_retrieval::select_strategy(&query);
                (choice.strategy, choice.reason)
            }
        };

        // Phase 2 で実装済みなのは GLOBAL / DOCUMENT_LEVEL のみ。
        // 未実装の戦略は **黙って別物を返さず**、GLOBAL で実行した上で明示する。
        let mut strategy_reason = strategy_reason;
        let effective = match strategy {
            RetrievalStrategy::Global
            | RetrievalStrategy::DocumentLevel
            | RetrievalStrategy::CrossDocument => strategy,
            other => {
                degraded.push(format!("strategy_not_implemented:{}", other.as_str()));
                // 理由と実行内容がずれると trace が読めない。必ず注記する。
                strategy_reason = format!(
                    "{strategy_reason}（ただし {} は未実装のため GLOBAL で実行）",
                    other.as_str()
                );
                RetrievalStrategy::Global
            }
        };

        // Document type words describe intent, never an implicit scope.
        let filters = explicit_filters(&req)?;
        if effective == RetrievalStrategy::DocumentLevel && filters.doc_types.is_empty() {
            strategy_reason.push_str("。種別指定がないため全文書種別を検索");
        }

        // ── 検索（既存実装に委譲。順序も含めて同じ意味論を保つ）
        if req
            .similarity_threshold
            .is_some_and(|value| !(0.0..=1.0).contains(&value))
        {
            return Err(AppError::Validation("類似度下限は 0〜1 です".into()));
        }
        let graph_filter = to_store_search_filter(&filters, &req.document_ids);
        let search_started = std::time::Instant::now();
        let mut tx = self.begin_search_snapshot(auth, project).await?;
        let search = self
            .search_scoped(
                &mut tx,
                project,
                SearchRequest {
                    query: query.clone(),
                    mode: SearchMode::Hybrid,
                    filters,
                    top_k: req.top_k,
                    rerank: req.rerank,
                    graph_assist: false,
                    include: vec!["quote".into()],
                },
                &req.document_ids,
                req.similarity_threshold,
            )
            .await?;
        let search_ms = search_started.elapsed().as_millis() as i64;

        let mut chunks: Vec<RetrievedChunk> = Vec::new();
        let mut source_by_revision = HashMap::new();
        for result in &search.results {
            source_by_revision
                .entry((result.document.id.0, result.revision.id.0))
                .or_insert_with(|| SourceDocument {
                    id: result.document.id,
                    title: result.document.title.clone(),
                    doc_type: result.document.doc_type.as_str().to_owned(),
                    revision_id: result.revision.id,
                });
            chunks.push(RetrievedChunk {
                text_match: result.text_match,
                chunk_id: result.chunk_id,
                document_id: result.document.id,
                revision_id: result.revision.id,
                quote: result.quote.clone(),
                locator: result.locator.clone(),
                // 階層は Phase 4。今は空で返し、UI 側は「未取得」と扱う。
                node_path: Vec::new(),
                score: result.score,
                // `/search` は経路ごとの生スコアを外に出していないため、
                // ここでは**融合後の値だけ**を載せる（偽の内訳を作らない）。
                raw_scores: vec![RawScore {
                    source: result.sources.join("+"),
                    score: result.score,
                }],
                recall_sources: result.sources.clone(),
                evidence_id: result.evidence_id,
                via: None,
            });
        }
        degraded.extend(search.degraded.iter().cloned());

        // ── グラフ拡張（CROSS_DOCUMENT）
        let mut relationships: Vec<RelationPath> = Vec::new();
        let mut graph_stage: Option<RetrievalStage> = None;

        if effective == RetrievalStrategy::CrossDocument {
            let graph_started = std::time::Instant::now();
            let mut graph = req.graph.clone();
            if !matches!(graph.direction.as_str(), "" | "IN" | "OUT" | "BOTH") {
                return Err(AppError::Validation(
                    "関係の方向は OUT / IN / BOTH です".into(),
                ));
            }
            if !(0.0..=1.0).contains(&graph.min_confidence) {
                return Err(AppError::Validation("関係の信頼度は 0〜1 です".into()));
            }
            let bounded_depth = graph.depth.clamp(1, 3);
            if bounded_depth != graph.depth {
                degraded.push(format!("graph_depth_clamped:{}", graph.depth));
            }
            if bounded_depth > 1 {
                degraded.push("graph_depth_limited_to_one".into());
            }
            let max_related = graph.max_related.clamp(0, 100);
            if max_related != graph.max_related {
                degraded.push(format!("graph_max_related_clamped:{}", graph.max_related));
            }
            graph.max_related = max_related;
            let (mut expanded, paths, dropped_limit, dropped_dup) = self
                .expand_cross_document(&mut tx, project, &chunks, &graph, &graph_filter)
                .await?;
            let seeds: Vec<(String, f64)> = chunks
                .iter()
                .take(5)
                .map(|chunk| (chunk.chunk_id.0.to_string(), chunk.score))
                .collect();
            let all_seeds: HashSet<_> = chunks.iter().map(|chunk| chunk.chunk_id.0).collect();
            let wanted: Vec<Uuid> = expanded
                .iter()
                .filter_map(|hit| Uuid::parse_str(&hit.chunk_id).ok())
                .collect();
            let mut related = self
                .store()
                .chunks_by_ids(&mut tx, project.0, &wanted, &graph_filter)
                .await?;
            if self
                .resolve_quotes(&mut tx, project, &query, &mut related)
                .await?
            {
                degraded.push("coverage_partial".to_string());
            }
            let mut rows: HashMap<_, _> =
                related.into_iter().map(|row| (row.chunk_id, row)).collect();
            let before_scope = expanded.len();
            expanded.retain(|hit| {
                Uuid::parse_str(&hit.chunk_id).is_ok_and(|id| rows.contains_key(&id))
            });
            let dropped_scope = before_scope - expanded.len();
            if dropped_scope > 0 {
                degraded.push(format!("graph_out_of_scope:{dropped_scope}"));
            }
            let before_dedup = expanded.len();
            expanded.retain(|hit| {
                Uuid::parse_str(&hit.chunk_id).is_ok_and(|id| !all_seeds.contains(&id))
            });
            let candidates = before_scope as i64;
            let filtered_duplicates = before_dedup - expanded.len();
            let outcome =
                engine_retrieval::merge_expanded(&seeds, expanded, max_related as usize, 0.7);
            let graph_dropped_by_limit = dropped_limit + outcome.dropped_by_limit as i64;
            if graph_dropped_by_limit > 0 {
                degraded.push(format!("graph_truncated:{graph_dropped_by_limit}"));
            }
            let duplicate_count =
                dropped_dup + outcome.dropped_duplicate as i64 + filtered_duplicates as i64;
            if duplicate_count > 0 {
                degraded.push(format!("graph_duplicate_skipped:{duplicate_count}"));
            }
            let mut added = 0i64;
            for hit in outcome.kept {
                let Ok(chunk_id) = Uuid::parse_str(&hit.chunk_id) else {
                    continue;
                };
                let Ok(from) = Uuid::parse_str(&hit.from_chunk) else {
                    continue;
                };
                let Some(row) = rows.remove(&chunk_id) else {
                    continue;
                };
                let path = RelationPath {
                    from,
                    to: row.chunk_id,
                    relation: hit.relation.clone(),
                    confidence: hit.confidence as f32,
                    evidence_id: paths
                        .iter()
                        .find(|path| {
                            path.from == from
                                && path.to == row.chunk_id
                                && path.relation == hit.relation
                                && f64::from(path.confidence) == hit.confidence
                        })
                        .and_then(|path| path.evidence_id),
                };
                relationships.push(path.clone());
                source_by_revision
                    .entry((row.document_id, row.revision_id))
                    .or_insert_with(|| SourceDocument {
                        id: DocumentId(row.document_id),
                        title: row.document_title,
                        doc_type: row.doc_type,
                        revision_id: RevisionId(row.revision_id),
                    });
                chunks.push(RetrievedChunk {
                    // A related chapter is a suggestion, not a direct search result.
                    text_match: false,
                    chunk_id: ChunkId(row.chunk_id),
                    document_id: DocumentId(row.document_id),
                    revision_id: RevisionId(row.revision_id),
                    quote: row.quote,
                    locator: row.locator,
                    node_path: Vec::new(),
                    score: seeds.iter().find(|(id, _)| id == &hit.from_chunk).map_or(
                        0.0,
                        |(_, score)| {
                            score * 0.7_f64.powi(hit.hop.saturating_sub(1) as i32) * hit.confidence
                        },
                    ),
                    raw_scores: vec![RawScore {
                        source: "graph".into(),
                        score: hit.confidence,
                    }],
                    recall_sources: vec!["graph".into()],
                    evidence_id: row.evidence_id.map(EvidenceId),
                    via: Some(path),
                });
                added += 1;
            }
            graph_stage = Some(RetrievalStage {
                seq: 2,
                stage: "graph".into(),
                candidates,
                kept: added,
                latency_ms: graph_started.elapsed().as_millis() as i64,
            });
        }

        // ── コンテキスト（原文のみ。要約は入れない）
        let context_started = std::time::Instant::now();
        let inputs: Vec<engine_retrieval::ContextInput> = chunks
            .iter()
            .map(|chunk| engine_retrieval::ContextInput {
                chunk_id: chunk.chunk_id.0.to_string(),
                document_id: chunk.document_id.0.to_string(),
                title: source_by_revision
                    .get(&(chunk.document_id.0, chunk.revision_id.0))
                    .map(|source| source.title.clone())
                    .unwrap_or_default(),
                locator: chunk.locator.clone(),
                score: chunk.score,
                quote: chunk.quote.clone(),
            })
            .collect();
        let context: ContextBlock =
            engine_retrieval::build_context(&inputs, req.context.token_limit);
        let context_ms = context_started.elapsed().as_millis() as i64;

        // ── 出典（重複除去。順序は初出）
        let sources = chunks
            .iter()
            .filter_map(|chunk| {
                source_by_revision.remove(&(chunk.document_id.0, chunk.revision_id.0))
            })
            .collect();

        let latency_ms = started.elapsed().as_millis() as i64;
        let mut stages = vec![RetrievalStage {
            seq: 1,
            stage: "search".into(),
            candidates: search.total_candidates,
            kept: search.results.len() as i64,
            latency_ms: search_ms,
        }];
        if let Some(stage) = graph_stage {
            stages.push(stage);
        }
        stages.push(RetrievalStage {
            seq: stages.len() as i32 + 1,
            stage: "context".into(),
            candidates: chunks.len() as i64,
            kept: context.entries.len() as i64,
            latency_ms: context_ms,
        });

        let retrieval_id = Uuid::new_v4();
        let stats = RetrievalStats {
            candidates: search.total_candidates,
            returned: chunks.len() as i64,
            context_tokens: context.tokens,
            latency_ms,
        };

        // ── 痕跡（原文は入れない。要約だけ）
        let run = store::RetrievalRunDraft {
            id: retrieval_id,
            project_id: project.0,
            query: query.clone(),
            strategy: effective.as_str().to_string(),
            strategy_reason: strategy_reason.clone(),
            request: serde_json::json!({
                "requested_strategy": req.strategy.map(|s| s.as_str()),
                "top_k": req.top_k,
                "rerank": req.rerank,
                "document_ids": graph_filter.document_ids,
                "effective_revision_id": graph_filter.revision_id,
                "effective_doc_types": graph_filter.doc_types,
                "effective_business_domain": graph_filter.business_domain,
                "similarity_threshold": req.similarity_threshold,
                "document_types": req.document_types.iter().map(|t| t.as_str()).collect::<Vec<_>>(),
                "graph": {
                    "depth": req.graph.depth,
                    "direction": req.graph.direction,
                    "relationship_types": req.graph.relationship_types,
                    "max_related": req.graph.max_related,
                    "min_confidence": req.graph.min_confidence,
                },
                "context_token_limit": req.context.token_limit,
            }),
            response_stats: serde_json::json!({
                "candidates": stats.candidates,
                "returned": stats.returned,
                "context_tokens": stats.context_tokens,
                "context_dropped": context.dropped,
            }),
            degraded: degraded.clone(),
            latency_ms,
            created_by: Some(auth.user_id.0),
        };
        let stage_drafts: Vec<store::RetrievalStageDraft> = stages
            .iter()
            .map(|stage| store::RetrievalStageDraft {
                seq: stage.seq,
                stage: stage.stage.clone(),
                input_summary: serde_json::json!({
                    "query_chars": query.chars().count(),
                    "query_hash": engine_rag::sha256_hex(query.as_bytes()),
                }),
                output_summary: serde_json::json!({ "kept": stage.kept }),
                candidates: stage.candidates,
                kept: stage.kept,
                latency_ms: stage.latency_ms,
            })
            .collect();
        self.store()
            .insert_retrieval_run(&mut tx, &run, &stage_drafts)
            .await?;
        store::commit(tx).await?;

        Ok((
            RetrievalResponse {
                retrieval_id,
                query,
                selected_strategy: effective,
                strategy_reason,
                chunks,
                relationships,
                sources,
                context,
                stages,
                degraded,
                stats,
            },
            search,
        ))
    }

    /// 指定なしは本人のみ。プロジェクト全体の履歴を読む操作は権限を確認し、
    /// 監査記録の保存が成功した場合に限り応答する。監査には検索文を複製しない。
    pub async fn retrieval_runs(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        limit: i64,
        project_audit: bool,
        trace: &str,
    ) -> Result<RetrievalRunListResponse, AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        let role = self
            .store()
            .role_in(&mut tx, auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        let permission = if project_audit {
            Permission::AuditQuery
        } else {
            Permission::Search
        };
        if !permission.access_for(role).can_read() {
            return Err(AppError::Forbidden("検索履歴の参照権限がありません".into()));
        }
        let author = (!project_audit).then_some(auth.user_id.0);
        let rows = self
            .store()
            .retrieval_runs(&mut tx, project.0, author, limit.clamp(1, 100))
            .await?;
        if project_audit {
            self.store()
                .append_audit(
                    &mut tx,
                    &store::AuditDraft {
                        project_id: Some(project.0),
                        actor_type: "USER".into(),
                        actor_id: auth.user_id.to_string(),
                        action: "knowledge.retrieval_history.read".into(),
                        target_type: Some("project".into()),
                        target_id: Some(project.to_string()),
                        input_digest: None,
                        result: "SUCCESS".into(),
                        detail: serde_json::json!({"scope":"project","returned":rows.len()}),
                        trace_id: Some(trace.to_owned()),
                    },
                )
                .await?;
        }
        store::commit(tx).await?;
        Ok(RetrievalRunListResponse {
            items: rows
                .into_iter()
                .map(|row| RetrievalRunSummary {
                    id: row.id,
                    query: row.query,
                    strategy: row.strategy,
                    strategy_reason: row.strategy_reason,
                    latency_ms: row.latency_ms,
                    degraded: row.degraded,
                    created_at: row.created_at,
                })
                .collect(),
        })
    }
}

impl App {
    /// 跨文档扩展：chunk 之间的关系 + 章节级图关系。
    ///
    /// 2 経路を持つ理由: 段落レベルの引用は `chunk_relation`（精密・人手）、
    /// 章レベルの派生/実装は `graph_meta.relationship`（既存の投影）。
    /// どちらも **根拠のない自動推定はしない**。
    #[allow(clippy::type_complexity)]
    async fn expand_cross_document(
        &self,
        tx: &mut store::Tx<'_>,
        project: ProjectId,
        chunks: &[RetrievedChunk],
        graph: &contracts::GraphOptions,
        filter: &store::SearchFilter,
    ) -> Result<
        (
            Vec<engine_retrieval::ExpandedHit>,
            Vec<contracts::RelationPath>,
            i64,
            i64,
        ),
        AppError,
    > {
        let seeds: Vec<Uuid> = chunks
            .iter()
            .take(5)
            .map(|chunk| chunk.chunk_id.0)
            .collect();
        if seeds.is_empty() || graph.max_related == 0 {
            return Ok((Vec::new(), Vec::new(), 0, 0));
        }
        let direction = if graph.direction.is_empty() {
            "BOTH"
        } else {
            graph.direction.as_str()
        };
        let mut expanded = Vec::new();
        let mut paths: Vec<RelationPath> = Vec::new();
        let cap = graph.max_related.max(1) * 2;
        let request = store::ChunkRelationQuery {
            project_id: project.0,
            chunk_ids: &seeds,
            rel_types: &graph.relationship_types,
            direction,
            min_confidence: graph.min_confidence,
            limit: cap + 1,
            filter,
        };
        let explicit = self.store().chunk_relations(tx, request.clone()).await?;
        let sections = self.store().section_relations(tx, request).await?;
        // Count known overflow only (a sentinel per clipped source).
        let dropped_limit =
            i64::from(explicit.len() > cap as usize) + i64::from(sections.len() > cap as usize);
        let explicit = explicit.iter().take(cap as usize).map(|rel| {
            let (from, to) = if direction != "IN" && seeds.contains(&rel.src_chunk_id) {
                (rel.src_chunk_id, rel.dst_chunk_id)
            } else {
                (rel.dst_chunk_id, rel.src_chunk_id)
            };
            (from, to, rel)
        });
        let sections = sections
            .iter()
            .take(cap as usize)
            .map(|rel| (rel.src_chunk_id, rel.dst_chunk_id, rel));
        for (from, to, relation) in explicit.chain(sections) {
            expanded.push(engine_retrieval::ExpandedHit {
                chunk_id: to.to_string(),
                from_chunk: from.to_string(),
                relation: relation.relation.clone(),
                confidence: f64::from(relation.confidence),
                hop: 1,
            });
            paths.push(RelationPath {
                from,
                to,
                relation: relation.relation.clone(),
                confidence: relation.confidence,
                evidence_id: relation.evidence_id.map(EvidenceId),
            });
        }

        Ok((expanded, paths, dropped_limit, 0))
    }
}
