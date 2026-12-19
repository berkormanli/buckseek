//! Metadata filter DSL parser, RoaringBitmap pre-filter evaluator, and post-filter matcher.

use crate::types::MetadataMap;
use roaring::RoaringBitmap;
use serde_json::Value;
use std::collections::BTreeMap;

/// Encode a metadata scalar value into a canonical filter bitmap key `field=val`.
pub fn filter_key(field: &str, value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(format!("{field}=s:{s}")),
        Value::Bool(b) => Some(format!("{field}=b:{b}")),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(format!("{field}=i:{i}"))
            } else if let Some(u) = n.as_u64() {
                Some(format!("{field}=u:{u}"))
            } else {
                n.as_f64().map(|f| format!("{field}=f:{f}"))
            }
        }
        _ => None,
    }
}

/// Extract all canonical bitmap keys for a document's metadata map.
pub fn document_filter_keys(metadata: &MetadataMap) -> Vec<String> {
    let mut keys = Vec::new();
    for (field, val) in metadata {
        match val {
            Value::Array(arr) => {
                for item in arr {
                    if let Some(k) = filter_key(field, item) {
                        keys.push(k);
                    }
                }
            }
            other => {
                if let Some(k) = filter_key(field, other) {
                    keys.push(k);
                }
            }
        }
    }
    keys
}

/// Collect exact-match filter bitmap keys needed to pre-filter a query.
pub fn required_bitmap_keys(filter: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    collect_keys(filter, &mut keys);
    keys.sort();
    keys.dedup();
    keys
}

fn collect_keys(filter: &Value, out: &mut Vec<String>) {
    let Some(obj) = filter.as_object() else {
        return;
    };
    for (k, v) in obj {
        if k == "$and" || k == "$or" {
            if let Some(arr) = v.as_array() {
                for sub in arr {
                    collect_keys(sub, out);
                }
            }
        } else if let Some(op_obj) = v.as_object() {
            if let Some(in_arr) = op_obj.get("$in").and_then(|x| x.as_array()) {
                for item in in_arr {
                    if let Some(fk) = filter_key(k, item) {
                        out.push(fk);
                    }
                }
            }
            if let Some(eq_val) = op_obj.get("$eq") {
                if let Some(fk) = filter_key(k, eq_val) {
                    out.push(fk);
                }
            }
        } else if let Some(fk) = filter_key(k, v) {
            out.push(fk);
        }
    }
}

/// Return true if a filter contains predicates that require metadata inspection (ranges, $ne).
pub fn needs_post_filter(filter: &Value) -> bool {
    let Some(obj) = filter.as_object() else {
        return false;
    };
    for (k, v) in obj {
        if k == "$and" || k == "$or" {
            if let Some(arr) = v.as_array() {
                if arr.iter().any(needs_post_filter) {
                    return true;
                }
            }
        } else if let Some(op_obj) = v.as_object() {
            for op in op_obj.keys() {
                if matches!(op.as_str(), "$ne" | "$gt" | "$gte" | "$lt" | "$lte") {
                    return true;
                }
            }
        }
    }
    false
}

/// Evaluate the bitmap-expressible subset of a filter against fetched RoaringBitmaps.
/// Returns `None` if no bitmap constraint applies (meaning all docs pass pre-filter).
pub fn eval_bitmap_filter(
    filter: &Value,
    bitmaps: &BTreeMap<String, RoaringBitmap>,
    total_docs: u32,
) -> Option<RoaringBitmap> {
    let obj = filter.as_object()?;
    let mut acc: Option<RoaringBitmap> = None;

    for (k, v) in obj {
        let current = if k == "$and" {
            let arr = v.as_array()?;
            let mut sub_acc: Option<RoaringBitmap> = None;
            for item in arr {
                if let Some(bm) = eval_bitmap_filter(item, bitmaps, total_docs) {
                    sub_acc = Some(match sub_acc {
                        Some(mut a) => {
                            a &= &bm;
                            a
                        }
                        None => bm,
                    });
                }
            }
            sub_acc
        } else if k == "$or" {
            let arr = v.as_array()?;
            let mut union = RoaringBitmap::new();
            let mut all_constrainable = true;
            for item in arr {
                if let Some(bm) = eval_bitmap_filter(item, bitmaps, total_docs) {
                    union |= bm;
                } else {
                    all_constrainable = false;
                }
            }
            if all_constrainable {
                Some(union)
            } else {
                None
            }
        } else if let Some(op_obj) = v.as_object() {
            let mut op_acc: Option<RoaringBitmap> = None;
            if let Some(eq_val) = op_obj.get("$eq") {
                if let Some(fk) = filter_key(k, eq_val) {
                    op_acc = Some(bitmaps.get(&fk).cloned().unwrap_or_default());
                }
            }
            if let Some(in_arr) = op_obj.get("$in").and_then(|x| x.as_array()) {
                let mut union = RoaringBitmap::new();
                for item in in_arr {
                    if let Some(fk) = filter_key(k, item) {
                        if let Some(bm) = bitmaps.get(&fk) {
                            union |= bm;
                        }
                    }
                }
                op_acc = Some(match op_acc {
                    Some(mut a) => {
                        a &= &union;
                        a
                    }
                    None => union,
                });
            }
            op_acc
        } else {
            filter_key(k, v).map(|fk| bitmaps.get(&fk).cloned().unwrap_or_default())
        };

        if let Some(bm) = current {
            acc = Some(match acc {
                Some(mut a) => {
                    a &= &bm;
                    a
                }
                None => bm,
            });
        }
    }

    // Clamp to valid doc range just in case
    if let Some(ref mut bm) = acc {
        bm.remove_range(total_docs..=u32::MAX);
    }
    acc
}

/// Evaluate the full filter expression against a document's metadata map.
pub fn matches_metadata(filter: &Value, metadata: Option<&MetadataMap>) -> bool {
    let Some(obj) = filter.as_object() else {
        return true;
    };
    for (k, v) in obj {
        if k == "$and" {
            if let Some(arr) = v.as_array() {
                if !arr.iter().all(|sub| matches_metadata(sub, metadata)) {
                    return false;
                }
            }
        } else if k == "$or" {
            if let Some(arr) = v.as_array() {
                if !arr.iter().any(|sub| matches_metadata(sub, metadata)) {
                    return false;
                }
            }
        } else {
            let field_val = metadata.and_then(|m| m.get(k));
            if let Some(op_obj) = v.as_object() {
                if !eval_ops(field_val, op_obj) {
                    return false;
                }
            } else if !value_equals(field_val, v) {
                return false;
            }
        }
    }
    true
}

fn value_equals(field_val: Option<&Value>, expected: &Value) -> bool {
    match field_val {
        None => false,
        Some(Value::Array(arr)) => arr.iter().any(|item| scalar_eq(item, expected)),
        Some(v) => scalar_eq(v, expected),
    }
}

fn scalar_eq(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

fn eval_ops(field_val: Option<&Value>, ops: &serde_json::Map<String, Value>) -> bool {
    for (op, expected) in ops {
        match op.as_str() {
            "$eq" => {
                if !value_equals(field_val, expected) {
                    return false;
                }
            }
            "$ne" => {
                if value_equals(field_val, expected) {
                    return false;
                }
            }
            "$in" => {
                let ok = expected
                    .as_array()
                    .map(|arr| arr.iter().any(|item| value_equals(field_val, item)))
                    .unwrap_or(false);
                if !ok {
                    return false;
                }
            }
            "$gte" => {
                if !compare_num(field_val, expected, |a, b| a >= b) {
                    return false;
                }
            }
            "$gt" => {
                if !compare_num(field_val, expected, |a, b| a > b) {
                    return false;
                }
            }
            "$lte" => {
                if !compare_num(field_val, expected, |a, b| a <= b) {
                    return false;
                }
            }
            "$lt" => {
                if !compare_num(field_val, expected, |a, b| a < b) {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

fn compare_num(field_val: Option<&Value>, expected: &Value, cmp: fn(f64, f64) -> bool) -> bool {
    let Some(a) = field_val.and_then(|v| v.as_f64()) else {
        return false;
    };
    let Some(b) = expected.as_f64() else {
        return false;
    };
    cmp(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_filter_matching() {
        let mut meta = MetadataMap::new();
        meta.insert("category".into(), json!("storage"));
        meta.insert("year".into(), json!(2026));
        meta.insert("active".into(), json!(true));
        meta.insert("score".into(), json!(0.85));
        meta.insert("tags".into(), json!(["r2", "rust"]));

        assert!(matches_metadata(&json!({"category": "storage"}), Some(&meta)));
        assert!(matches_metadata(&json!({"category": {"$ne": "ai"}}), Some(&meta)));
        assert!(matches_metadata(&json!({"category": {"$in": ["ai", "storage"]}}), Some(&meta)));
        assert!(matches_metadata(&json!({"year": {"$gte": 2025, "$lte": 2026}}), Some(&meta)));
        assert!(matches_metadata(&json!({"year": {"$gt": 2025, "$lt": 2027}}), Some(&meta)));
        assert!(matches_metadata(&json!({"tags": "rust"}), Some(&meta)));
        assert!(!matches_metadata(&json!({"year": {"$lt": 2026}}), Some(&meta)));
        assert!(!matches_metadata(&json!({"category": {"$ne": "storage"}}), Some(&meta)));
        assert!(matches_metadata(
            &json!({"$and": [{"active": true}, {"$or": [{"category": "ai"}, {"category": "storage"}]}]}),
            Some(&meta)
        ));
        assert!(!matches_metadata(&json!({"category": "storage"}), None));
    }

    #[test]
    fn test_bitmap_keys_and_eval_filter() {
        let mut meta = MetadataMap::new();
        meta.insert("cat".into(), json!("storage"));
        meta.insert("ok".into(), json!(true));
        meta.insert("n".into(), json!(42));
        meta.insert("ratio".into(), json!(1.5));
        meta.insert("tags".into(), json!(["r2", "wasm"]));

        let doc_keys = document_filter_keys(&meta);
        assert!(doc_keys.contains(&"cat=s:storage".to_string()));
        assert!(doc_keys.contains(&"ok=b:true".to_string()));
        assert!(doc_keys.contains(&"n=i:42".to_string()));
        assert!(doc_keys.contains(&"ratio=f:1.5".to_string()));
        assert!(doc_keys.contains(&"tags=s:r2".to_string()));
        assert!(doc_keys.contains(&"tags=s:wasm".to_string()));

        let f = json!({
            "$and": [
                { "cat": { "$in": ["storage", "search"] } },
                { "ok": { "$eq": true } },
                { "n": { "$gte": 10 } }
            ]
        });
        assert!(needs_post_filter(&f));
        assert!(!needs_post_filter(&json!({ "cat": "storage" })));
        let req = required_bitmap_keys(&f);
        assert_eq!(req, vec!["cat=s:search", "cat=s:storage", "ok=b:true"]);

        let mut bms = BTreeMap::new();
        let mut bm_storage = RoaringBitmap::new();
        bm_storage.extend([0u32, 1, 5, 99]); // 99 will be clamped by total_docs=10
        let mut bm_ok = RoaringBitmap::new();
        bm_ok.extend([1u32, 2, 5, 99]);
        bms.insert("cat=s:storage".into(), bm_storage);
        bms.insert("ok=b:true".into(), bm_ok);

        let res = eval_bitmap_filter(&f, &bms, 10).unwrap();
        assert_eq!(res.iter().collect::<Vec<_>>(), vec![1, 5]);

        // Unconstrained range-only filter returns None
        assert!(eval_bitmap_filter(&json!({ "n": { "$gte": 1 } }), &bms, 10).is_none());

        // Missing value yields empty bitmap
        let empty = eval_bitmap_filter(&json!({ "cat": "nonexistent" }), &bms, 10).unwrap();
        assert!(empty.is_empty());

        // $or where one branch is unconstrained returns None (cannot pre-filter safely)
        assert!(eval_bitmap_filter(
            &json!({ "$or": [{ "cat": "storage" }, { "n": { "$gt": 5 } }] }),
            &bms,
            10
        )
        .is_none());
    }
}
