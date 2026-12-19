export type Metric = "cosine" | "dot" | "l2";
export type Quantization = "sq8" | "bq1" | "pq8" | "f16";
export type TextAnalyzer = "simple" | "english" | "turkish";

export interface R2BucketLike {
  get(key: string, options?: unknown): Promise<unknown>;
  put(key: string, value: unknown, options?: unknown): Promise<unknown>;
  delete(key: string): Promise<void>;
}

export interface IndexConfig {
  bucket: string | R2BucketLike;
  prefix?: string;
  endpoint?: string;
  dimensions?: number;
  metric?: Metric;
  quantization?: Quantization;
  analyzer?: TextAnalyzer;
  maxCacheBytes?: number;
  readOnly?: boolean;
  compactionThreshold?: number;
  autoCompact?: boolean;
  writeBatchSize?: number;
  forceBackend?: "native" | "wasm";
}

export interface Document {
  id: string;
  text?: string;
  fields?: Record<string, string>;
  vector?: Float32Array | number[];
  metadata?: Record<string, string | number | boolean | string[]>;
}

export interface SearchQuery {
  text?: string;
  vector?: Float32Array | number[];
  filter?: Record<string, unknown>;
  topK?: number;
  nprobe?: number;
  fusion?: { mode: "rrf"; k?: number } | { mode: "weighted"; alpha: number };
  includeMetadata?: boolean;
  fieldWeights?: Record<string, number>;
  prefixMatching?: boolean;
  fuzzyMaxEdits?: number;
  includeSnippets?: boolean;
}

export interface SearchHit {
  id: string;
  score: number;
  bm25Score?: number;
  vectorScore?: number;
  metadata?: Record<string, unknown>;
  snippet?: string;
}

export interface UpsertResult {
  generation: number;
  segmentKey: string;
  docsIndexed: number;
  totalDocs: number;
  compactionScheduled: boolean;
  needsCompaction: boolean;
}

export interface DeleteResult {
  generation: number;
  deletedCount: number;
  tombstonesKey?: string;
}

export interface CompactResult {
  generation: number;
  baseSegmentKey?: string;
  totalDocs: number;
  reclaimedDocs: number;
  deletedObjects: number;
  retrainedCodebook: boolean;
}

export class BuckseekError extends Error {
  code: string;
  constructor(code: string, message: string);
}

export class Index {
  readonly backend: "native" | "wasm";
  upsert(docs: Document[]): Promise<UpsertResult>;
  queueUpsert(docs: Document[]): Promise<UpsertResult | null>;
  flush(): Promise<UpsertResult>;
  pendingCount(): Promise<number>;
  delete(ids: string[]): Promise<DeleteResult>;
  search(query: SearchQuery): Promise<SearchHit[]>;
  refresh(): Promise<boolean>;
  compact(): Promise<CompactResult>;
  waitForCompaction(): Promise<CompactResult | null>;
  isCompacting(): Promise<boolean>;
}

export function openIndex(config: IndexConfig): Promise<Index>;
