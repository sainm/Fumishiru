import type { components } from "../generated/api";

export type Schemas = components["schemas"];
export type Me = Schemas["MeResponse"];
export type AuthConfigResponse = Schemas["AuthConfigResponse"];
export type SessionSummary = Schemas["SessionSummary"];
export type SessionListResponse = Schemas["SessionListResponse"];
export type RevokeOtherSessionsResponse = Schemas["RevokeOtherSessionsResponse"];
export type MemberSummary = Schemas["MemberSummary"];
export type MemberListResponse = Schemas["MemberListResponse"];
export type Membership = Schemas["MembershipSummary"];
export type LoginResponse = Schemas["LoginResponse"];

export function canManageDocuments(membership: Membership): boolean {
  return ["OWNER", "ARCHITECT", "DEVELOPER"].includes(membership.role);
}

export type DocType = Schemas["DocType"];
export type DocumentSummary = Schemas["DocumentSummary"];
export type DocumentListResponse = Schemas["DocumentListResponse"];
export type DocumentDetail = Schemas["DocumentDetail"];
export type RevisionSummary = Schemas["RevisionSummary"];
export type RevisionListResponse = Schemas["RevisionListResponse"];
export type RegisterRevisionResponse = Schemas["RegisterRevisionResponse"];
export type RegisterDocumentRequest = Schemas["RegisterDocumentRequest"];
export type RegisterDocumentResponse = Schemas["RegisterDocumentResponse"];
export type UploadUrlRequest = Schemas["UploadUrlRequest"];
export type UploadUrlResponse = Schemas["UploadUrlResponse"];
export type ParseAcceptedResponse = Schemas["ParseAcceptedResponse"];
export type JobResponse = Schemas["JobResponse"];
export type JobStatus = Schemas["JobStatus"];
export type RetrievalRequest = Schemas["RetrievalRequest"];
export type RetrievalResponse = Schemas["RetrievalResponse"];
export type RetrievedChunk = Schemas["RetrievedChunk"];
export type SearchRequest = Schemas["SearchRequest"];
export type SearchResponse = Schemas["SearchResponse"];
export type SearchResult = Schemas["SearchResult"];
export type EvidenceResponse = Schemas["EvidenceResponse"];
export type Problem = Schemas["Problem"];
export type TreeResponse = Schemas["TreeResponse"];
export type TreeNode = Schemas["TreeNode"];
export type DocumentChunkListResponse = Schemas["DocumentChunkListResponse"];
export type DocumentChunkSummary = Schemas["DocumentChunkSummary"];
export type IndexBuildSummary = Schemas["IndexBuildSummary"] & {
  job_id?: string | null;
  job_status?: JobStatus | null;
  error_message?: string | null;
  target_chunks?: number | null;
};
export type EmbeddingModelOption = Schemas["EmbeddingModelOption"] & { model_id?: string };
export type EmbeddingModelListResponse = Schemas["EmbeddingModelListResponse"];
export type IndexBuildListResponse = Schemas["IndexBuildListResponse"];
export type CreateIndexBuildResponse = Schemas["CreateIndexBuildResponse"];
export type GraphEntity = Schemas["GraphEntity"];
export type GraphEdge = Schemas["GraphEdge"];
export type GraphEntitySearchResponse = Schemas["GraphEntitySearchResponse"];
export type GraphNeighborsResponse = Schemas["GraphNeighborsResponse"];
export type GraphSubgraphResponse = Schemas["GraphSubgraphResponse"];
export type GraphPathResponse = Schemas["GraphPathResponse"];
export type TraceabilityResponse = Schemas["TraceabilityResponse"];
export type OntologyEntityType = Schemas["OntologyEntityType"];
export type OntologyRelationType = Schemas["OntologyRelationType"];
export type OntologyResponse = Schemas["OntologyResponse"];
export type OntologyVersionListResponse = Schemas["OntologyVersionListResponse"];
export type GraphStatsResponse = Schemas["GraphStatsResponse"];
export type GraphRebuildResponse = Schemas["GraphRebuildResponse"];
export type PublishOntologyResponse = Schemas["PublishOntologyResponse"];
export const DOC_TYPES: DocType[] = [
  "DETAILED_DESIGN",
  "BASIC_DESIGN",
  "UI_SPEC",
  "DB_SPEC",
  "API_SPEC",
  "TEST_SPEC",
  "REQUIREMENT",
  "MANUAL",
  "OTHER",
];

export interface PdfLocator {
  kind?: string;
  page?: number;
  page_end?: number;
  char_range?: [number, number];
  bbox?: number[] | null;
  sheet?: string;
  range?: string;
  anchor_cell?: string;
  region_id?: string;
  rows?: [number, number];
  row?: number;
  section_path?: string[];
  paragraph?: number;
  paragraph_end?: number;
  table?: number;
  row_start?: number;
  row_end?: number;
  slide?: number;
  title?: string;
  shape_id?: string;
  shape_ids?: string[];
}

export function asLocator(value: unknown): PdfLocator {
  return (typeof value === "object" && value !== null ? value : {}) as PdfLocator;
}


export const PROJECTED_TYPES = new Set(["Document", "Sheet", "Section", "Region", "Table"]);
