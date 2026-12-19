"""Buckseek Python SDK — uses compiled PyO3 `_buckseek` wheel if installed,
or transparently bridges via ctypes to `target/release/libbuckseek_ffi`."""

from __future__ import annotations

import ctypes
import json
import pathlib
from typing import Any

try:
    from . import _buckseek as _pyo3_mod  # type: ignore
except ImportError:
    _pyo3_mod = None


class BuckseekError(RuntimeError):
    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message


def _to_vec(v: Any) -> list[float] | None:
    if v is None:
        return None
    if hasattr(v, "tolist"):
        return [float(x) for x in v.tolist()]
    return [float(x) for x in v]


def _load_ffi_lib() -> ctypes.CDLL:
    repo_root = pathlib.Path(__file__).resolve().parents[4]
    release_dir = repo_root / "target" / "release"
    for name in ("libbuckseek_ffi.dylib", "libbuckseek_ffi.so", "buckseek_ffi.dll"):
        p = release_dir / name
        if p.exists():
            lib = ctypes.CDLL(str(p))
            lib.buckseek_open.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
            lib.buckseek_open.restype = ctypes.c_void_p
            for fn in ("buckseek_upsert", "buckseek_queue_upsert", "buckseek_delete", "buckseek_search"):
                getattr(lib, fn).argtypes = [ctypes.c_void_p, ctypes.c_char_p]
                getattr(lib, fn).restype = ctypes.c_void_p
            for fn in ("buckseek_refresh", "buckseek_compact", "buckseek_flush", "buckseek_wait_for_compaction"):
                getattr(lib, fn).argtypes = [ctypes.c_void_p]
                getattr(lib, fn).restype = ctypes.c_void_p
            lib.buckseek_close.argtypes = [ctypes.c_void_p]
            lib.buckseek_free_string.argtypes = [ctypes.c_void_p]
            return lib
    raise BuckseekError("ERR_STORAGE", f"libbuckseek_ffi not found in {release_dir}")


def _unwrap_cstr(lib: ctypes.CDLL, ptr: int) -> Any:
    if not ptr:
        raise BuckseekError("ERR_STORAGE", "null FFI response pointer")
    try:
        raw = ctypes.cast(ptr, ctypes.c_char_p).value
        if raw is None:
            raise BuckseekError("ERR_STORAGE", "empty FFI response")
        env = json.loads(raw.decode("utf-8"))
    finally:
        lib.buckseek_free_string(ptr)
    if not env.get("ok"):
        raise BuckseekError(env.get("code", "ERR_STORAGE"), env.get("error", "unknown error"))
    return env.get("data")


class Index:
    def __init__(self, backend: str, handle: Any, lib: ctypes.CDLL | None = None) -> None:
        self.backend = backend
        self._handle = handle
        self._lib = lib

    def close(self) -> None:
        if self._lib and self._handle:
            self._lib.buckseek_close(self._handle)
            self._handle = None

    def __enter__(self) -> "Index":
        return self

    def __exit__(self, *_: Any) -> None:
        self.close()

    def upsert(self, docs: list[dict[str, Any]]) -> dict[str, Any]:
        payload = [
            {
                **d,
                **({"vector": _to_vec(d["vector"])} if "vector" in d and d["vector"] is not None else {}),
            }
            for d in docs
        ]
        raw = json.dumps(payload)
        if self._lib is None:
            return json.loads(self._handle.upsert(raw))
        return _unwrap_cstr(self._lib, self._lib.buckseek_upsert(self._handle, raw.encode("utf-8")))

    def queue_upsert(self, docs: list[dict[str, Any]]) -> dict[str, Any] | None:
        payload = [
            {
                **d,
                **({"vector": _to_vec(d["vector"])} if "vector" in d and d["vector"] is not None else {}),
            }
            for d in docs
        ]
        raw = json.dumps(payload)
        if self._lib is None:
            res = self._handle.queue_upsert(raw)
            return json.loads(res) if res is not None else None
        return _unwrap_cstr(self._lib, self._lib.buckseek_queue_upsert(self._handle, raw.encode("utf-8")))

    def flush(self) -> dict[str, Any]:
        if self._lib is None:
            return json.loads(self._handle.flush())
        return _unwrap_cstr(self._lib, self._lib.buckseek_flush(self._handle))

    def delete(self, ids: list[str]) -> dict[str, Any]:
        raw = json.dumps(ids)
        if self._lib is None:
            return json.loads(self._handle.delete(raw))
        return _unwrap_cstr(self._lib, self._lib.buckseek_delete(self._handle, raw.encode("utf-8")))

    def search(
        self,
        text: str | None = None,
        vector: Any = None,
        filter: dict[str, Any] | None = None,
        top_k: int = 10,
        nprobe: int = 8,
        fusion: dict[str, Any] | None = None,
        include_metadata: bool = True,
        field_weights: dict[str, float] | None = None,
        prefix_matching: bool = True,
        fuzzy_max_edits: int = 1,
        include_snippets: bool = True,
    ) -> list[dict[str, Any]]:
        query: dict[str, Any] = {
            "topK": top_k,
            "nprobe": nprobe,
            "includeMetadata": include_metadata,
            "prefixMatching": prefix_matching,
            "fuzzyMaxEdits": fuzzy_max_edits,
            "includeSnippets": include_snippets,
        }
        if text is not None:
            query["text"] = text
        if vector is not None:
            query["vector"] = _to_vec(vector)
        if filter is not None:
            query["filter"] = filter
        if fusion is not None:
            query["fusion"] = fusion
        if field_weights is not None:
            query["fieldWeights"] = field_weights
        raw = json.dumps(query)
        if self._lib is None:
            return json.loads(self._handle.search(raw))
        return _unwrap_cstr(self._lib, self._lib.buckseek_search(self._handle, raw.encode("utf-8")))

    def refresh(self) -> bool:
        if self._lib is None:
            return bool(self._handle.refresh())
        return bool(_unwrap_cstr(self._lib, self._lib.buckseek_refresh(self._handle)))

    def compact(self) -> dict[str, Any]:
        if self._lib is None:
            return json.loads(self._handle.compact())
        return _unwrap_cstr(self._lib, self._lib.buckseek_compact(self._handle))

    def wait_for_compaction(self) -> dict[str, Any] | None:
        if self._lib is None:
            res = self._handle.wait_for_compaction()
            return json.loads(res) if res is not None else None
        return _unwrap_cstr(self._lib, self._lib.buckseek_wait_for_compaction(self._handle))


def open_index(
    bucket: str,
    dimensions: int | None = None,
    metric: str = "cosine",
    quantization: str = "sq8",
    analyzer: str = "english",
    max_cache_bytes: int = 134_217_728,
    read_only: bool = False,
    compaction_threshold: int | None = None,
    auto_compact: bool = True,
    write_batch_size: int = 0,
) -> Index:
    cfg: dict[str, Any] = {
        "bucket": bucket,
        "metric": metric,
        "quantization": quantization,
        "analyzer": analyzer,
        "maxCacheBytes": max_cache_bytes,
        "readOnly": read_only,
        "autoCompact": auto_compact,
        "writeBatchSize": write_batch_size,
    }
    if dimensions is not None:
        cfg["dimensions"] = dimensions
    if compaction_threshold is not None:
        cfg["compactionThreshold"] = compaction_threshold
    cfg_json = json.dumps(cfg)

    if _pyo3_mod is not None:
        return Index("pyo3", _pyo3_mod.PyIndex.open(cfg_json))

    lib = _load_ffi_lib()
    err_ptr = ctypes.c_void_p()
    handle = lib.buckseek_open(cfg_json.encode("utf-8"), ctypes.byref(err_ptr))
    if not handle:
        _unwrap_cstr(lib, err_ptr.value or 0)
    return Index("ffi", handle, lib)
