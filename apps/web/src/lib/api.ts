import type {
  AuthConfigResponse,
  CreateIndexBuildResponse,
  DocumentChunkListResponse,
  DocumentDetail,
  DocumentListResponse,
  EmbeddingModelListResponse,
  EvidenceResponse,
  GraphEntitySearchResponse,
  GraphNeighborsResponse,
  GraphPathResponse,
  GraphRebuildResponse,
  GraphStatsResponse,
  GraphSubgraphResponse,
  IndexBuildListResponse,
  IndexBuildSummary,
  JobResponse,
  LoginResponse,
  Me,
  MemberListResponse,
  OntologyEntityType,
  OntologyRelationType,
  OntologyResponse,
  OntologyVersionListResponse,
  ParseAcceptedResponse,
  Problem,
  PublishOntologyResponse,
  RegisterDocumentRequest,
  RegisterDocumentResponse,
  RegisterRevisionResponse,
  RevisionListResponse,
  RevokeOtherSessionsResponse,
  SearchRequest,
  SearchResponse,
  SessionListResponse,
  TraceabilityResponse,
  TreeResponse,
  UploadUrlRequest,
  UploadUrlResponse,
} from "./types";

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly traceId: string;
  readonly detail?: string;

  constructor(status: number, code: string, traceId: string, detail?: string) {
    super(detail ?? code);
    this.status = status;
    this.code = code;
    this.traceId = traceId;
    this.detail = detail;
  }
}

type RequestInitWithJson = Omit<RequestInit, "body"> & { body?: unknown };

async function request<T>(path: string, init: RequestInitWithJson = {}): Promise<T> {
  const headers = new Headers(init.headers);
  let body: BodyInit | undefined;
  if (init.body !== undefined) {
    if (
      typeof init.body === "string" ||
      init.body instanceof Blob ||
      init.body instanceof FormData ||
      init.body instanceof URLSearchParams
    ) {
      body = init.body;
    } else {
      headers.set("content-type", "application/json");
      body = JSON.stringify(init.body);
    }
  }
  const response = await fetch(`/api/v1${path}`, {
    ...init,
    headers,
    body,
    credentials: "include",
  });
  if (response.status === 204) {
    return undefined as T;
  }
  const text = await response.text();
  const data = text ? (JSON.parse(text) as unknown) : undefined;
  if (!response.ok) {
    const problem = data as Problem | undefined;
    throw new ApiError(
      response.status,
      problem?.code ?? `HTTP_${response.status}`,
      problem?.trace_id ?? "",
      problem?.detail ?? undefined,
    );
  }
  return data as T;
}

export function login(loginId: string, password: string): Promise<LoginResponse> {
  return request<LoginResponse>("/auth/login", {
    method: "POST",
    body: { login_id: loginId, password },
  });
}

export function logout(): Promise<void> {
  return request<void>("/auth/logout", { method: "POST" });
}

export function authConfig(): Promise<AuthConfigResponse> {
  return request<AuthConfigResponse>("/auth/config");
}

export function listSessions(): Promise<SessionListResponse> {
  return request<SessionListResponse>("/auth/sessions");
}

export function revokeSession(sessionId: string): Promise<void> {
  return request<void>(`/auth/sessions/${sessionId}`, { method: "DELETE" });
}

export function logoutAll(): Promise<RevokeOtherSessionsResponse> {
  return request<RevokeOtherSessionsResponse>("/auth/logout-all", { method: "POST" });
}

export function listMembers(projectId: string): Promise<MemberListResponse> {
  return request<MemberListResponse>(`/projects/${projectId}/members`);
}

export function updateMemberRole(
  projectId: string,
  userId: string,
  role: string,
): Promise<void> {
  return request<void>(`/projects/${projectId}/members/${userId}`, {
    method: "PATCH",
    body: { role },
  });
}

export function me(): Promise<Me> {
  return request<Me>("/auth/me");
}

export function listDocuments(
  projectId: string,
  options: { q?: string; cursor?: string; limit?: number; docType?: string } = {},
): Promise<DocumentListResponse> {
  const params = new URLSearchParams();
  if (options.q) params.set("q", options.q);
  if (options.cursor) params.set("cursor", options.cursor);
  if (options.docType) params.set("doc_type", options.docType);
  params.set("limit", String(options.limit ?? 50));
  return request<DocumentListResponse>(`/projects/${projectId}/documents?${params.toString()}`);
}

export function createUploadUrl(
  projectId: string,
  body: UploadUrlRequest,
): Promise<UploadUrlResponse> {
  return request<UploadUrlResponse>(`/projects/${projectId}/documents:upload-url`, {
    method: "POST",
    body,
  });
}

export async function putPdf(uploadUrl: string, file: File, mimeType: string): Promise<void> {
  const url = new URL(uploadUrl, window.location.origin);
  const response = await fetch(`${url.pathname}${url.search}`, {
    method: "PUT",
    body: file,
    headers: { "content-type": mimeType },
    credentials: "include",
  });
  if (!response.ok) {
    throw new ApiError(response.status, "UPLOAD_FAILED", "", await response.text());
  }
}

export function registerDocument(
  projectId: string,
  body: RegisterDocumentRequest,
): Promise<RegisterDocumentResponse> {
  return request<RegisterDocumentResponse>(`/projects/${projectId}/documents`, {
    method: "POST",
    body,
  });
}

export function registerDocumentRevision(
  projectId: string,
  documentId: string,
  body: RegisterDocumentRequest,
): Promise<RegisterRevisionResponse> {
  return request<RegisterRevisionResponse>(`/projects/${projectId}/documents/${documentId}/revisions`, {
    method: "POST",
    body,
  });
}

export function getDocument(documentId: string): Promise<DocumentDetail> {
  return request<DocumentDetail>(`/documents/${documentId}`);
}

export function deleteDocument(documentId: string): Promise<void> {
  return request<void>(`/documents/${documentId}`, { method: "DELETE" });
}

export function parseDocument(
  documentId: string,
  revisionId: string,
  idempotencyKey: string,
): Promise<ParseAcceptedResponse> {
  return request<ParseAcceptedResponse>(
    `/documents/${documentId}/revisions/${revisionId}:parse`,
    { method: "POST", headers: { "idempotency-key": idempotencyKey } },
  );
}

export function getJob(jobId: string): Promise<JobResponse> {
  return request<JobResponse>(`/jobs/${jobId}`);
}

export function cancelJob(jobId: string): Promise<JobResponse> {
  return request<JobResponse>(`/jobs/${jobId}:cancel`, { method: "POST" });
}

export function search(projectId: string, body: SearchRequest): Promise<SearchResponse> {
  return request<SearchResponse>(`/projects/${projectId}/knowledge/search`, {
    method: "POST",
    body,
  });
}

export function retrieve(
  projectId: string,
  body: import("./types").RetrievalRequest & { rerank?: boolean },
): Promise<import("./types").RetrievalResponse> {
  return request(`/projects/${projectId}/retrieval:query`, { method: "POST", body });
}

export function getEvidence(evidenceId: string): Promise<EvidenceResponse> {
  return request<EvidenceResponse>(`/evidence/${evidenceId}`);
}

export function documentContentUrl(documentId: string): string {
  return `/api/v1/documents/${documentId}/content`;
}

export function documentRevisionContentUrl(documentId: string, revisionId: string): string {
  return `/api/v1/documents/${documentId}/revisions/${revisionId}/content`;
}

export function listDocumentRevisions(documentId: string): Promise<RevisionListResponse> {
  return request<RevisionListResponse>(`/documents/${documentId}/revisions`);
}

export function activateDocumentRevision(
  projectId: string,
  documentId: string,
  revisionId: string,
): Promise<RevisionListResponse> {
  return request<RevisionListResponse>(
    `/projects/${projectId}/documents/${documentId}/revisions/${revisionId}:activate`,
    { method: "POST" },
  );
}

export function jobEventsUrl(jobId: string): string {
  return `/api/v1/jobs/${jobId}/events`;
}

export function getDocumentTree(
  documentId: string,
  options: { revisionId?: string; parent?: string; limit?: number; cursor?: string } = {},
): Promise<TreeResponse> {
  const params = new URLSearchParams();
  if (options.revisionId) params.set("revision_id", options.revisionId);
  if (options.parent) params.set("parent", options.parent);
  params.set("limit", String(options.limit ?? 100));
  if (options.cursor) params.set("cursor", options.cursor);
  return request<TreeResponse>(`/documents/${documentId}/tree?${params.toString()}`);
}

export function getDocumentChunks(
  documentId: string,
  options: { revisionId?: string; limit?: number; cursor?: string } = {},
): Promise<DocumentChunkListResponse> {
  const params = new URLSearchParams();
  if (options.revisionId) params.set("revision_id", options.revisionId);
  params.set("limit", String(options.limit ?? 50));
  if (options.cursor) params.set("cursor", options.cursor);
  return request<DocumentChunkListResponse>(`/documents/${documentId}/chunks?${params.toString()}`);
}

export function listIndexBuilds(projectId: string): Promise<IndexBuildListResponse> {
  return request<IndexBuildListResponse>(`/projects/${projectId}/index-builds`);
}

export function listEmbeddingModels(projectId: string): Promise<EmbeddingModelListResponse> {
  return request<EmbeddingModelListResponse>(`/projects/${projectId}/embedding-models`);
}

export function createIndexBuild(
  projectId: string,
  model: string,
  modelId: string,
): Promise<CreateIndexBuildResponse> {
  return request<CreateIndexBuildResponse>(`/projects/${projectId}/index-builds`, {
    method: "POST",
    body: { model, model_id: modelId },
  });
}

export function activateIndexBuild(
  projectId: string,
  buildId: string,
): Promise<IndexBuildSummary> {
  return request<IndexBuildSummary>(`/projects/${projectId}/index-builds/${buildId}:activate`, {
    method: "POST",
  });
}

export function getOntology(projectId: string): Promise<OntologyResponse> {
  return request<OntologyResponse>(`/projects/${projectId}/graph/ontology`);
}

export function publishOntology(
  projectId: string,
  version: string,
  draft = false,
): Promise<PublishOntologyResponse> {
  return request<PublishOntologyResponse>(`/projects/${projectId}/graph/ontology/publish`, {
    method: "POST",
    body: { version, draft },
  });
}

export function listOntologyVersions(
  projectId: string,
): Promise<OntologyVersionListResponse> {
  return request<OntologyVersionListResponse>(
    `/projects/${projectId}/graph/ontology/versions`,
  );
}

export function createOntologyDraft(
  projectId: string,
  baseVersionId?: string | null,
): Promise<OntologyResponse> {
  return request<OntologyResponse>(`/projects/${projectId}/graph/ontology/drafts`, {
    method: "POST",
    body: { base_version_id: baseVersionId ?? null },
  });
}

export function upsertOntologyEntityType(
  projectId: string,
  entityType: OntologyEntityType,
): Promise<OntologyResponse> {
  return request<OntologyResponse>(
    `/projects/${projectId}/graph/ontology/entity-types`,
    { method: "PUT", body: entityType },
  );
}

export function upsertOntologyRelationType(
  projectId: string,
  relation: OntologyRelationType,
): Promise<OntologyResponse> {
  return request<OntologyResponse>(
    `/projects/${projectId}/graph/ontology/relation-types`,
    { method: "PUT", body: relation },
  );
}

export function deleteOntologyRelationType(
  projectId: string,
  name: string,
): Promise<OntologyResponse> {
  return request<OntologyResponse>(
    `/projects/${projectId}/graph/ontology/relation-types/${encodeURIComponent(name)}`,
    { method: "DELETE" },
  );
}

export function deleteOntologyEntityType(
  projectId: string,
  name: string,
): Promise<OntologyResponse> {
  return request<OntologyResponse>(
    `/projects/${projectId}/graph/ontology/entity-types/${encodeURIComponent(name)}`,
    { method: "DELETE" },
  );
}

export function searchGraphEntities(
  projectId: string,
  options: { q?: string; entityType?: string; limit?: number } = {},
): Promise<GraphEntitySearchResponse> {
  const params = new URLSearchParams();
  if (options.q) params.set("q", options.q);
  if (options.entityType) params.set("entity_type", options.entityType);
  params.set("limit", String(options.limit ?? 50));
  return request<GraphEntitySearchResponse>(
    `/projects/${projectId}/graph/entities?${params.toString()}`,
  );
}

export function getGraphSubgraph(
  projectId: string,
  root: string,
  depth = 2,
): Promise<GraphSubgraphResponse> {
  return request<GraphSubgraphResponse>(
    `/projects/${projectId}/graph/subgraph?root=${root}&depth=${depth}`,
  );
}

export function getGraphNeighbors(
  projectId: string,
  entityId: string,
): Promise<GraphNeighborsResponse> {
  return request<GraphNeighborsResponse>(
    `/projects/${projectId}/graph/entities/${entityId}/neighbors`,
  );
}

export function getGraphPath(
  projectId: string,
  src: string,
  dst: string,
): Promise<GraphPathResponse> {
  return request<GraphPathResponse>(
    `/projects/${projectId}/graph/path?src=${src}&dst=${dst}&max_depth=3`,
  );
}

export function getTraceability(
  projectId: string,
  entityId: string,
): Promise<TraceabilityResponse> {
  return request<TraceabilityResponse>(
    `/projects/${projectId}/graph/traceability/${entityId}`,
  );
}

export function getGraphStats(projectId: string): Promise<GraphStatsResponse> {
  return request<GraphStatsResponse>(`/projects/${projectId}/graph/stats`);
}

export function rebuildGraph(projectId: string): Promise<GraphRebuildResponse> {
  return request<GraphRebuildResponse>(`/projects/${projectId}/graph/rebuild`, {
    method: "POST",
  });
}
