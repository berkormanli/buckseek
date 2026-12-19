export declare class NativeIndex {
  static open(configJson: string): Promise<NativeIndex>;
  upsert(docsJson: string): Promise<string>;
  queueUpsert(docsJson: string): Promise<string | null>;
  flush(): Promise<string>;
  pendingCount(): Promise<number>;
  delete(idsJson: string): Promise<string>;
  search(queryJson: string): Promise<string>;
  refresh(): Promise<boolean>;
  compact(): Promise<string>;
  waitForCompaction(): Promise<string | null>;
  isCompacting(): Promise<boolean>;
}
