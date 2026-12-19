export declare class NativeIndex {
  static open(configJson: string): Promise<NativeIndex>;
  upsert(docsJson: string): Promise<string>;
  delete(idsJson: string): Promise<string>;
  search(queryJson: string): Promise<string>;
  refresh(): Promise<boolean>;
  compact(): Promise<string>;
}
