package buckseek

import (
	"context"
	"errors"
	"os"
	"testing"
)

func TestHybridSearchLifecycle(t *testing.T) {
	ctx := context.Background()
	idx, err := OpenIndex(ctx, Config{
		Bucket:       "memory://go-test",
		Dimensions:   4,
		Metric:       "cosine",
		Quantization: "sq8",
	})
	if err != nil {
		t.Fatalf("OpenIndex failed: %v", err)
	}
	defer idx.Close()

	up, err := idx.Upsert(ctx, []Document{
		{
			ID:       "go-1",
			Text:     "Rust WASM hybrid search on Cloudflare R2 range reads",
			Vector:   []float32{1, 0, 0, 0},
			Metadata: map[string]any{"lang": "go", "year": 2026},
		},
		{
			ID:       "go-2",
			Text:     "Static object storage with immutable bidx segments",
			Vector:   []float32{0, 1, 0, 0},
			Metadata: map[string]any{"lang": "rust", "year": 2025},
		},
	})
	if err != nil {
		t.Fatalf("Upsert failed: %v", err)
	}
	if up.DocsIndexed != 2 {
		t.Fatalf("expected 2 docs indexed, got %d", up.DocsIndexed)
	}

	hits, err := idx.Search(ctx, Query{
		Text:   "rust wasm r2",
		Vector: []float32{1, 0, 0, 0},
		Filter: map[string]any{"lang": "go"},
		TopK:   5,
		Fusion: &Fusion{Mode: "rrf", K: 60},
	})
	if err != nil {
		t.Fatalf("Search failed: %v", err)
	}
	if len(hits) != 1 || hits[0].ID != "go-1" {
		t.Fatalf("unexpected hits: %+v", hits)
	}

	del, err := idx.Delete(ctx, []string{"go-1"})
	if err != nil || del.DeletedCount != 1 {
		t.Fatalf("Delete failed: %+v, err=%v", del, err)
	}

	comp, err := idx.Compact(ctx)
	if err != nil || comp.TotalDocs != 1 || comp.ReclaimedDocs != 1 {
		t.Fatalf("Compact failed: %+v, err=%v", comp, err)
	}

	_, err = idx.Search(ctx, Query{Vector: []float32{1, 0}})
	var berr *BuckseekError
	if !errors.As(err, &berr) || berr.Code != "ERR_DIMENSION_MISMATCH" {
		t.Fatalf("expected ERR_DIMENSION_MISMATCH, got %v", err)
	}
}

func TestSearchModesFiltersAndOverwrite(t *testing.T) {
	ctx := context.Background()
	idx, err := OpenIndex(ctx, Config{
		Bucket:       "memory://go-modes",
		Dimensions:   4,
		Metric:       "cosine",
		Quantization: "pq8",
	})
	if err != nil {
		t.Fatal(err)
	}
	defer idx.Close()

	_, err = idx.Upsert(ctx, []Document{
		{ID: "d1", Text: "exact exact match", Vector: []float32{0, 1, 0, 0}, Metadata: map[string]any{"cat": "a", "year": 2026}},
		{ID: "d2", Text: "match", Vector: []float32{1, 0, 0, 0}, Metadata: map[string]any{"cat": "b", "year": 2024}},
	})
	if err != nil {
		t.Fatal(err)
	}

	// Weighted fusion favoring BM25 vs vector
	w0, err := idx.Search(ctx, Query{Text: "exact match", Vector: []float32{1, 0, 0, 0}, Fusion: &Fusion{Mode: "weighted", Alpha: 0.0}})
	if err != nil || len(w0) == 0 || w0[0].ID != "d1" {
		t.Fatalf("expected d1 for alpha=0, got %+v err=%v", w0, err)
	}
	w1, err := idx.Search(ctx, Query{Text: "exact match", Vector: []float32{1, 0, 0, 0}, Fusion: &Fusion{Mode: "weighted", Alpha: 1.0}})
	if err != nil || len(w1) == 0 || w1[0].ID != "d2" {
		t.Fatalf("expected d2 for alpha=1, got %+v err=%v", w1, err)
	}

	// Complex filter + IncludeMetadata=false
	noMeta := false
	fh, err := idx.Search(ctx, Query{
		Text:            "match",
		Filter:          map[string]any{"cat": map[string]any{"$in": []string{"a", "c"}}, "year": map[string]any{"$gte": 2025}},
		IncludeMetadata: &noMeta,
	})
	if err != nil || len(fh) != 1 || fh[0].Metadata != nil {
		t.Fatalf("unexpected filtered hits: %+v err=%v", fh, err)
	}

	// Overwrite deduplication
	if _, err := idx.Upsert(ctx, []Document{{ID: "d1", Text: "replaced text", Vector: []float32{0, 0, 1, 0}}}); err != nil {
		t.Fatal(err)
	}
	old, _ := idx.Search(ctx, Query{Text: "exact"})
	if len(old) != 0 {
		t.Fatalf("expected old term gone after overwrite, got %+v", old)
	}
	updated, _ := idx.Search(ctx, Query{Text: "replaced"})
	if len(updated) != 1 || updated[0].ID != "d1" {
		t.Fatalf("expected updated doc, got %+v", updated)
	}
}

func TestFilePersistenceAndReadOnly(t *testing.T) {
	ctx := context.Background()
	dir, err := os.MkdirTemp("", "buckseek-go-*")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	uri := "file://" + dir

	writer, err := OpenIndex(ctx, Config{Bucket: uri, Dimensions: 4, Metric: "cosine"})
	if err != nil {
		t.Fatalf("open writer: %v", err)
	}
	if _, err := writer.Upsert(ctx, []Document{{ID: "g-persist", Text: "durable file index", Vector: []float32{0, 0, 1, 0}}}); err != nil {
		t.Fatalf("upsert: %v", err)
	}
	writer.Close()

	reader, err := OpenIndex(ctx, Config{Bucket: uri, ReadOnly: true})
	if err != nil {
		t.Fatalf("open reader: %v", err)
	}
	defer reader.Close()
	hits, err := reader.Search(ctx, Query{Text: "durable", Vector: []float32{0, 0, 1, 0}, TopK: 3})
	if err != nil || len(hits) != 1 || hits[0].ID != "g-persist" {
		t.Fatalf("unexpected persisted hits: %+v, err=%v", hits, err)
	}
	updated, err := reader.Refresh(ctx)
	if err != nil || updated {
		t.Fatalf("expected unchanged refresh, got updated=%v err=%v", updated, err)
	}
	_, err = reader.Upsert(ctx, []Document{{ID: "blocked", Text: "nope"}})
	var berr *BuckseekError
	if !errors.As(err, &berr) || berr.Code != "ERR_READ_ONLY" {
		t.Fatalf("expected ERR_READ_ONLY, got %v", err)
	}
}
