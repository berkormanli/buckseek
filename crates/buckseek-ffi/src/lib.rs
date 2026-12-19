//! Stable C-ABI exports for Go (CGO), Python (ctypes fallback), and C consumers.

use buckseek::{
    open_uri, AnyStore, BuckseekError, Document, Index, IndexConfig, Metric, Quantization,
    SearchQuery, TextAnalyzer,
};
use serde_json::json;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::Mutex;
use tokio::runtime::Runtime;

pub struct BuckseekHandle {
    rt: Runtime,
    index: Mutex<Index<AnyStore>>,
}

fn cstr_to_str<'a>(p: *const c_char) -> Result<&'a str, String> {
    if p.is_null() {
        return Err("null string pointer".into());
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|e| format!("invalid utf-8: {e}"))
}

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s).unwrap_or_else(|_| CString::new("{}").unwrap()).into_raw()
}

fn ok_json<T: serde::Serialize>(value: &T) -> *mut c_char {
    let payload = json!({ "ok": true, "data": value });
    to_c_string(payload.to_string())
}

fn err_json(code: &str, msg: &str) -> *mut c_char {
    let payload = json!({ "ok": false, "code": code, "error": msg });
    to_c_string(payload.to_string())
}

fn berr_json(e: &BuckseekError) -> *mut c_char {
    err_json(e.code(), &e.to_string())
}

#[no_mangle]
pub extern "C" fn buckseek_open(
    config_json: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut BuckseekHandle {
    let raw = match cstr_to_str(config_json) {
        Ok(s) => s,
        Err(e) => {
            if !err_out.is_null() {
                unsafe { *err_out = err_json("ERR_INVALID_FORMAT", &e) };
            }
            return ptr::null_mut();
        }
    };
    let val: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            if !err_out.is_null() {
                unsafe { *err_out = err_json("ERR_INVALID_FORMAT", &e.to_string()) };
            }
            return ptr::null_mut();
        }
    };

    let mut cfg = IndexConfig::default();
    if let Some(b) = val.get("bucket").and_then(|v| v.as_str()) {
        cfg = cfg.bucket(b);
    }
    if let Some(ep) = val.get("endpoint").and_then(|v| v.as_str()) {
        cfg = cfg.endpoint(ep);
    }
    if let Some(d) = val.get("dimensions").and_then(|v| v.as_u64()) {
        cfg = cfg.dimensions(d as usize);
    }
    if let Some(m) = val.get("metric").and_then(|v| v.as_str()) {
        cfg = cfg.metric(match m {
            "dot" => Metric::Dot,
            "l2" => Metric::L2,
            _ => Metric::Cosine,
        });
    }
    if let Some(q) = val.get("quantization").and_then(|v| v.as_str()) {
        cfg = cfg.quantization(match q {
            "bq1" => Quantization::Bq1,
            "pq8" => Quantization::Pq8,
            "f16" => Quantization::F16,
            _ => Quantization::Sq8,
        });
    }
    if let Some(a) = val.get("analyzer").and_then(|v| v.as_str()) {
        match TextAnalyzer::from_name(a) {
            Some(parsed) => cfg = cfg.analyzer(parsed),
            None => {
                if !err_out.is_null() {
                    unsafe {
                        *err_out = err_json("ERR_INVALID_FORMAT", &format!("unknown analyzer '{a}'"))
                    };
                }
                return ptr::null_mut();
            }
        }
    }
    if let Some(ro) = val.get("readOnly").and_then(|v| v.as_bool()) {
        cfg = cfg.read_only(ro);
    }
    if let Some(mc) = val.get("maxCacheBytes").and_then(|v| v.as_u64()) {
        cfg = cfg.max_cache_bytes(mc as usize);
    }
    if let Some(ct) = val.get("compactionThreshold").and_then(|v| v.as_u64()) {
        cfg = cfg.compaction_threshold(ct as usize);
    }
    if let Some(ac) = val.get("autoCompact").and_then(|v| v.as_bool()) {
        cfg = cfg.auto_compact(ac);
    }
    if let Some(wb) = val.get("writeBatchSize").and_then(|v| v.as_u64()) {
        cfg = cfg.write_batch_size(wb as usize);
    }

    let rt = match Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            if !err_out.is_null() {
                unsafe { *err_out = err_json("ERR_STORAGE", &e.to_string()) };
            }
            return ptr::null_mut();
        }
    };
    match rt.block_on(open_uri(cfg)) {
        Ok(idx) => Box::into_raw(Box::new(BuckseekHandle {
            rt,
            index: Mutex::new(idx),
        })),
        Err(e) => {
            if !err_out.is_null() {
                unsafe { *err_out = berr_json(&e) };
            }
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn buckseek_upsert(
    handle: *mut BuckseekHandle,
    docs_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let raw = match cstr_to_str(docs_json) {
        Ok(s) => s,
        Err(e) => return err_json("ERR_INVALID_QUERY", &e),
    };
    let docs: Vec<Document> = match serde_json::from_str(raw) {
        Ok(d) => d,
        Err(e) => return err_json("ERR_INVALID_QUERY", &format!("invalid docs json: {e}")),
    };
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.upsert(&docs)) {
        Ok(res) => ok_json(&res),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_queue_upsert(
    handle: *mut BuckseekHandle,
    docs_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let raw = match cstr_to_str(docs_json) {
        Ok(s) => s,
        Err(e) => return err_json("ERR_INVALID_QUERY", &e),
    };
    let docs: Vec<Document> = match serde_json::from_str(raw) {
        Ok(d) => d,
        Err(e) => return err_json("ERR_INVALID_QUERY", &format!("invalid docs json: {e}")),
    };
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.queue_upsert(&docs)) {
        Ok(res) => ok_json(&res),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_flush(handle: *mut BuckseekHandle) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.flush()) {
        Ok(res) => ok_json(&res),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_delete(
    handle: *mut BuckseekHandle,
    ids_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let raw = match cstr_to_str(ids_json) {
        Ok(s) => s,
        Err(e) => return err_json("ERR_INVALID_QUERY", &e),
    };
    let ids: Vec<String> = match serde_json::from_str(raw) {
        Ok(d) => d,
        Err(e) => return err_json("ERR_INVALID_QUERY", &format!("invalid ids json: {e}")),
    };
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.delete(&ids)) {
        Ok(res) => ok_json(&res),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_search(
    handle: *mut BuckseekHandle,
    query_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let raw = match cstr_to_str(query_json) {
        Ok(s) => s,
        Err(e) => return err_json("ERR_INVALID_QUERY", &e),
    };
    let q: SearchQuery = match serde_json::from_str(raw) {
        Ok(d) => d,
        Err(e) => return err_json("ERR_INVALID_QUERY", &format!("invalid query json: {e}")),
    };
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.search(&q)) {
        Ok(hits) => ok_json(&hits),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_refresh(handle: *mut BuckseekHandle) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.refresh()) {
        Ok(updated) => ok_json(&updated),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_compact(handle: *mut BuckseekHandle) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.compact()) {
        Ok(res) => ok_json(&res),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_wait_for_compaction(handle: *mut BuckseekHandle) -> *mut c_char {
    if handle.is_null() {
        return err_json("ERR_INVALID_QUERY", "null handle");
    }
    let h = unsafe { &*handle };
    let mut idx = h.index.lock().unwrap();
    match h.rt.block_on(idx.wait_for_compaction()) {
        Ok(res) => ok_json(&res),
        Err(e) => berr_json(&e),
    }
}

#[no_mangle]
pub extern "C" fn buckseek_close(handle: *mut BuckseekHandle) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle));
        }
    }
}

#[no_mangle]
pub extern "C" fn buckseek_free_string(s: *mut c_char) {
    if !s.is_null() {
        unsafe {
            drop(CString::from_raw(s));
        }
    }
}
