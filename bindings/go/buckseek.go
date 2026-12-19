package buckseek

/*
#cgo CFLAGS: -I${SRCDIR}/../../crates/buckseek-ffi/include
#cgo LDFLAGS: -L${SRCDIR}/../../target/release -lbuckseek_ffi -Wl,-rpath,${SRCDIR}/../../target/release
#include <stdlib.h>
#include <string.h>
#include "buckseek.h"
*/
import "C"
import (
	"context"
	"encoding/json"
	"fmt"
	"unsafe"
)

type Config struct {
	Bucket              string `json:"bucket,omitempty"`
	Endpoint            string `json:"endpoint,omitempty"`
	Dimensions          int    `json:"dimensions,omitempty"`
	Metric              string `json:"metric,omitempty"`
	Quantization        string `json:"quantization,omitempty"`
	Analyzer            string `json:"analyzer,omitempty"`
	MaxCacheBytes       int    `json:"maxCacheBytes,omitempty"`
	ReadOnly            bool   `json:"readOnly,omitempty"`
	CompactionThreshold int    `json:"compactionThreshold,omitempty"`
	AutoCompact         *bool  `json:"autoCompact,omitempty"`
	WriteBatchSize      int    `json:"writeBatchSize,omitempty"`
}

type Document struct {
	ID       string            `json:"id"`
	Text     string            `json:"text,omitempty"`
	Fields   map[string]string `json:"fields,omitempty"`
	Vector   []float32         `json:"vector,omitempty"`
	Metadata map[string]any    `json:"metadata,omitempty"`
}

type Fusion struct {
	Mode  string  `json:"mode"`
	K     float32 `json:"k,omitempty"`
	Alpha float32 `json:"alpha,omitempty"`
}

type Query struct {
	Text            string             `json:"text,omitempty"`
	Vector          []float32          `json:"vector,omitempty"`
	Filter          map[string]any     `json:"filter,omitempty"`
	TopK            int                `json:"topK,omitempty"`
	Nprobe          int                `json:"nprobe,omitempty"`
	Fusion          *Fusion            `json:"fusion,omitempty"`
	IncludeMetadata *bool              `json:"includeMetadata,omitempty"`
	FieldWeights    map[string]float32 `json:"fieldWeights,omitempty"`
	PrefixMatching  *bool              `json:"prefixMatching,omitempty"`
	FuzzyMaxEdits   *uint8             `json:"fuzzyMaxEdits,omitempty"`
	IncludeSnippets *bool              `json:"includeSnippets,omitempty"`
}

type SearchHit struct {
	ID          string         `json:"id"`
	Score       float32        `json:"score"`
	BM25Score   *float32       `json:"bm25Score,omitempty"`
	VectorScore *float32       `json:"vectorScore,omitempty"`
	Metadata    map[string]any `json:"metadata,omitempty"`
	Snippet     string         `json:"snippet,omitempty"`
}

type UpsertResult struct {
	Generation          uint64 `json:"generation"`
	SegmentKey          string `json:"segmentKey"`
	DocsIndexed         int    `json:"docsIndexed"`
	TotalDocs           uint64 `json:"totalDocs"`
	CompactionScheduled bool   `json:"compactionScheduled"`
	NeedsCompaction     bool   `json:"needsCompaction"`
}

type DeleteResult struct {
	Generation    uint64 `json:"generation"`
	DeletedCount  int    `json:"deletedCount"`
	TombstonesKey string `json:"tombstonesKey,omitempty"`
}

type CompactResult struct {
	Generation        uint64 `json:"generation"`
	BaseSegmentKey    string `json:"baseSegmentKey,omitempty"`
	TotalDocs         uint64 `json:"totalDocs"`
	ReclaimedDocs     uint64 `json:"reclaimedDocs"`
	DeletedObjects    int    `json:"deletedObjects"`
	RetrainedCodebook bool   `json:"retrainedCodebook"`
}

type BuckseekError struct {
	Code    string
	Message string
}

func (e *BuckseekError) Error() string {
	return fmt.Sprintf("%s: %s", e.Code, e.Message)
}

type ffiEnvelope struct {
	OK    bool            `json:"ok"`
	Data  json.RawMessage `json:"data"`
	Code  string          `json:"code"`
	Error string          `json:"error"`
}

type Index struct {
	handle *C.BuckseekHandle
}

func parseEnvelope(cstr *C.char, out any) error {
	if cstr == nil {
		return &BuckseekError{Code: "ERR_STORAGE", Message: "null FFI response"}
	}
	defer C.buckseek_free_string(cstr)
	raw := C.GoBytes(unsafe.Pointer(cstr), C.int(C.strlen(cstr)))
	var env ffiEnvelope
	if err := json.Unmarshal(raw, &env); err != nil {
		return err
	}
	if !env.OK {
		return &BuckseekError{Code: env.Code, Message: env.Error}
	}
	if out != nil && len(env.Data) > 0 {
		return json.Unmarshal(env.Data, out)
	}
	return nil
}

func OpenIndex(_ context.Context, cfg Config) (*Index, error) {
	b, err := json.Marshal(cfg)
	if err != nil {
		return nil, err
	}
	cCfg := C.CString(string(b))
	defer C.free(unsafe.Pointer(cCfg))
	var errOut *C.char
	h := C.buckseek_open(cCfg, &errOut)
	if h == nil {
		return nil, parseEnvelope(errOut, nil)
	}
	return &Index{handle: h}, nil
}

func (idx *Index) Close() {
	if idx.handle != nil {
		C.buckseek_close(idx.handle)
		idx.handle = nil
	}
}

func (idx *Index) Upsert(_ context.Context, docs []Document) (*UpsertResult, error) {
	b, err := json.Marshal(docs)
	if err != nil {
		return nil, err
	}
	cDocs := C.CString(string(b))
	defer C.free(unsafe.Pointer(cDocs))
	var res UpsertResult
	if err := parseEnvelope(C.buckseek_upsert(idx.handle, cDocs), &res); err != nil {
		return nil, err
	}
	return &res, nil
}

func (idx *Index) QueueUpsert(_ context.Context, docs []Document) (*UpsertResult, error) {
	b, err := json.Marshal(docs)
	if err != nil {
		return nil, err
	}
	cDocs := C.CString(string(b))
	defer C.free(unsafe.Pointer(cDocs))
	var res *UpsertResult
	if err := parseEnvelope(C.buckseek_queue_upsert(idx.handle, cDocs), &res); err != nil {
		return nil, err
	}
	return res, nil
}

func (idx *Index) Flush(_ context.Context) (*UpsertResult, error) {
	var res UpsertResult
	if err := parseEnvelope(C.buckseek_flush(idx.handle), &res); err != nil {
		return nil, err
	}
	return &res, nil
}

func (idx *Index) Delete(_ context.Context, ids []string) (*DeleteResult, error) {
	b, err := json.Marshal(ids)
	if err != nil {
		return nil, err
	}
	cIDs := C.CString(string(b))
	defer C.free(unsafe.Pointer(cIDs))
	var res DeleteResult
	if err := parseEnvelope(C.buckseek_delete(idx.handle, cIDs), &res); err != nil {
		return nil, err
	}
	return &res, nil
}

func (idx *Index) Search(_ context.Context, q Query) ([]SearchHit, error) {
	b, err := json.Marshal(q)
	if err != nil {
		return nil, err
	}
	cQ := C.CString(string(b))
	defer C.free(unsafe.Pointer(cQ))
	var hits []SearchHit
	if err := parseEnvelope(C.buckseek_search(idx.handle, cQ), &hits); err != nil {
		return nil, err
	}
	return hits, nil
}

func (idx *Index) Refresh(_ context.Context) (bool, error) {
	var updated bool
	if err := parseEnvelope(C.buckseek_refresh(idx.handle), &updated); err != nil {
		return false, err
	}
	return updated, nil
}

func (idx *Index) Compact(_ context.Context) (*CompactResult, error) {
	var res CompactResult
	if err := parseEnvelope(C.buckseek_compact(idx.handle), &res); err != nil {
		return nil, err
	}
	return &res, nil
}

func (idx *Index) WaitForCompaction(_ context.Context) (*CompactResult, error) {
	var res *CompactResult
	if err := parseEnvelope(C.buckseek_wait_for_compaction(idx.handle), &res); err != nil {
		return nil, err
	}
	return res, nil
}
