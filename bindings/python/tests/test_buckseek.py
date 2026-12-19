import pytest
from buckseek import BuckseekError, open_index


def test_python_hybrid_search_lifecycle():
    with open_index(bucket="memory://py-test", dimensions=4, metric="cosine") as idx:
        docs = [
            {
                "id": "py-1",
                "text": "Rust WASM hybrid search with Cloudflare R2 range reads",
                "vector": [1.0, 0.0, 0.0, 0.0],
                "metadata": {"lang": "python", "year": 2026},
            },
            {
                "id": "py-2",
                "text": "Static object storage bidx binary segment format",
                "vector": [0.0, 1.0, 0.0, 0.0],
                "metadata": {"lang": "rust", "year": 2025},
            },
        ]
        try:
            import numpy as np

            query_vec = np.array([1.0, 0.0, 0.0, 0.0], dtype=np.float32)
        except ImportError:
            query_vec = [1.0, 0.0, 0.0, 0.0]

        up = idx.upsert(docs)
        assert up["docsIndexed"] == 2

        hits = idx.search(
            text="rust wasm r2",
            vector=query_vec,
            filter={"lang": "python"},
            top_k=5,
            fusion={"mode": "rrf", "k": 60},
        )
        assert len(hits) == 1
        assert hits[0]["id"] == "py-1"

        del_res = idx.delete(["py-1"])
        assert del_res["deletedCount"] == 1

        comp = idx.compact()
        assert comp["totalDocs"] == 1
        assert comp["reclaimedDocs"] == 1

        with pytest.raises(BuckseekError) as exc_info:
            idx.search(vector=[1.0, 0.0])
        assert exc_info.value.code == "ERR_DIMENSION_MISMATCH"


def test_python_search_modes_filters_and_overwrite():
    with open_index(bucket="memory://py-modes", dimensions=4, metric="cosine") as idx:
        idx.upsert(
            [
                {
                    "id": "p1",
                    "text": "exact exact term",
                    "vector": [0.0, 1.0, 0.0, 0.0],
                    "metadata": {"cat": "a", "year": 2026},
                },
                {
                    "id": "p2",
                    "text": "term",
                    "vector": [1.0, 0.0, 0.0, 0.0],
                    "metadata": {"cat": "b", "year": 2024},
                },
            ]
        )

        # Weighted fusion
        w0 = idx.search(text="exact term", vector=[1.0, 0.0, 0.0, 0.0], fusion={"mode": "weighted", "alpha": 0.0})
        assert w0[0]["id"] == "p1"
        w1 = idx.search(text="exact term", vector=[1.0, 0.0, 0.0, 0.0], fusion={"mode": "weighted", "alpha": 1.0})
        assert w1[0]["id"] == "p2"

        # Complex filter + include_metadata=False
        fh = idx.search(
            text="term",
            filter={"$and": [{"cat": {"$in": ["a", "b"]}}, {"year": {"$gte": 2025}}]},
            include_metadata=False,
        )
        assert len(fh) == 1
        assert fh[0]["id"] == "p1"
        assert "metadata" not in fh[0]

        # Overwrite deduplication
        idx.upsert([{"id": "p1", "text": "replaced content", "vector": [0.0, 0.0, 1.0, 0.0]}])
        assert idx.search(text="exact") == []
        updated = idx.search(text="replaced")
        assert len(updated) == 1 and updated[0]["id"] == "p1"


@pytest.mark.parametrize("quant", ["sq8", "bq1", "pq8", "f16"])
def test_python_quantizations(quant):
    with open_index(bucket=f"memory://py-{quant}", dimensions=8, metric="cosine", quantization=quant) as idx:
        docs = [
            {"id": f"q-{i}", "text": f"quant {quant} doc {i}", "vector": [1.0 if i == 0 else -0.5] * 8}
            for i in range(16)
        ]
        idx.upsert(docs)
        hits = idx.search(vector=[1.0] * 8, top_k=3)
        assert len(hits) == 3
        comp = idx.compact()
        assert comp["totalDocs"] == 16


def test_python_file_persistence_and_readonly(tmp_path):
    uri = f"file://{tmp_path}"
    with open_index(bucket=uri, dimensions=4, metric="cosine") as writer:
        writer.upsert([{"id": "py-disk", "text": "persisted python segment", "vector": [0.0, 0.0, 0.0, 1.0]}])

    with open_index(bucket=uri, read_only=True) as reader:
        hits = reader.search(text="persisted python", vector=[0.0, 0.0, 0.0, 1.0], top_k=3)
        assert len(hits) == 1
        assert hits[0]["id"] == "py-disk"
        assert reader.refresh() is False
        with pytest.raises(BuckseekError) as exc_info:
            reader.upsert([{"id": "blocked", "text": "nope"}])
        assert exc_info.value.code == "ERR_READ_ONLY"
