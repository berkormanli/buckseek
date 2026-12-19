//! Property-based fuzzing tests for all Buckseek binary decoders.
//! Verifies zero panics on arbitrary byte slices and mutated valid payloads.

use buckseek_core::bidx::{
    decode_bitmap_block, decode_cluster_block, decode_doc_store_block, decode_posting_block,
    encode_bitmap_block, encode_cluster_block, encode_doc_store_block, encode_posting_block,
    read_bidx_directory, write_bidx, BidxHeader, BidxTrailer, DocStoreBlock, StoredDocEntry,
    BIDX_VERSION, FLAG_FLAT_SMALL_SEGMENT,
};
use buckseek_core::cbook::Codebook;
use buckseek_core::compress::decompress_zstd;
use buckseek_core::crc::crc32c;
use buckseek_core::fst_dict::TermDict;
use buckseek_core::quantize::{decode_f16, decode_sq8, encode_sq8, score_encoded};
use buckseek_core::tombstone::TombstoneSet;
use buckseek_core::varint::{decode_postings, decode_varint};
use buckseek_core::{Metric, Quantization};
use proptest::prelude::*;
use roaring::RoaringBitmap;
use std::collections::BTreeMap;

fn sample_bidx() -> Vec<u8> {
    let header = BidxHeader {
        version: BIDX_VERSION,
        flags: FLAG_FLAT_SMALL_SEGMENT,
        doc_count: 1,
        dimensions: 4,
        avg_doc_len: 2.0,
        cluster_count: 1,
        doc_store_block_count: 1,
        metric: Metric::Cosine,
        quantization: Quantization::Sq8,
    };
    let mut postings = BTreeMap::new();
    postings.insert("text\0rust".into(), vec![(0, 2)]);
    let mut bm = RoaringBitmap::new();
    bm.insert(0);
    let mut filters = BTreeMap::new();
    filters.insert("cat=s:core".into(), bm);
    let docs = vec![DocStoreBlock {
        start_doc_id: 0,
        docs: vec![StoredDocEntry {
            id: "d0".into(),
            metadata: None,
            text: Some("rust search".into()),
            fields: None,
        }],
    }];
    write_bidx(
        header,
        vec![vec![(0, encode_sq8(&[1.0, 0.0, 0.0, 0.0]))]],
        postings,
        filters,
        docs,
        64,
        vec![2],
        vec![],
    )
    .unwrap()
    .bytes
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn fuzz_arbitrary_bytes_no_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = BidxHeader::from_bytes(&bytes);
        let _ = BidxTrailer::from_bytes(&bytes);
        let _ = read_bidx_directory(&bytes);
        let _ = decode_cluster_block(&bytes);
        let _ = decode_posting_block(&bytes);
        let _ = decode_bitmap_block(&bytes);
        let _ = decode_doc_store_block(&bytes);
        let _ = Codebook::from_bytes(&bytes);
        let _ = TombstoneSet::from_bytes(&bytes);
        let mut pos = 0;
        let _ = decode_varint(&bytes, &mut pos);
        let _ = decode_postings(&bytes);
        let _ = TermDict::from_bytes(bytes.clone());
        let _ = decompress_zstd(&bytes, 1024 * 1024);
        let _ = decode_sq8(&bytes);
        let _ = decode_f16(&bytes);
        let q = [1.0f32, 0.0, 0.0, 0.0];
        let _ = score_encoded(&q, 1.0, &bytes, 4, Metric::Cosine, Quantization::Sq8);
        let _ = score_encoded(&q, 1.0, &bytes, 4, Metric::Cosine, Quantization::Bq1);
        let _ = score_encoded(&q, 1.0, &bytes, 4, Metric::Cosine, Quantization::F16);
    }

    #[test]
    fn fuzz_crc_sealed_arbitrary_payload_no_panic(payload in proptest::collection::vec(any::<u8>(), 0..512)) {
        // Bypass CRC gate by sealing arbitrary payload bytes to fuzz inner parsers deeply!
        let mut sealed = payload.clone();
        sealed.extend_from_slice(&crc32c(&payload).to_le_bytes());

        let _ = decode_cluster_block(&sealed);
        let _ = decode_posting_block(&sealed);
        let _ = decode_bitmap_block(&sealed);
        let _ = decode_doc_store_block(&sealed);
        let _ = Codebook::from_bytes(&sealed);
        let _ = TombstoneSet::from_bytes(&sealed);

        // Also test magic-prefixed sealed payloads for cbook and tombstones
        let mut cbook_payload = b"BKCB\x01\x00\x00\x00".to_vec();
        cbook_payload.extend_from_slice(&payload);
        cbook_payload.extend_from_slice(&crc32c(&cbook_payload).to_le_bytes());
        let _ = Codebook::from_bytes(&cbook_payload);

        let mut tomb_payload = b"BKTB\x01\x00\x00\x00".to_vec();
        tomb_payload.extend_from_slice(&payload);
        tomb_payload.extend_from_slice(&crc32c(&tomb_payload).to_le_bytes());
        let _ = TombstoneSet::from_bytes(&tomb_payload);
    }

    #[test]
    fn fuzz_mutated_valid_bidx_and_blocks(
        flip_idx in 0usize..2048,
        xor_mask in 1u8..=255,
        trunc_pct in 0usize..=100,
    ) {
        let base = sample_bidx();
        let mut mutated = base.clone();
        let pos = flip_idx % mutated.len();
        mutated[pos] ^= xor_mask;
        let _ = read_bidx_directory(&mutated);

        let new_len = (base.len() * trunc_pct) / 100;
        let _ = read_bidx_directory(&base[..new_len]);

        let cb = encode_cluster_block(&[(0, encode_sq8(&[1.0, 2.0, 3.0, 4.0]))]);
        let mut cb_m = cb.clone();
        let cb_len = cb_m.len();
        cb_m[flip_idx % cb_len] ^= xor_mask;
        let _ = decode_cluster_block(&cb_m);

        let pb = encode_posting_block(&[(0, 1), (5, 3), (100, 2)]).unwrap();
        let mut pb_m = pb.clone();
        let pb_len = pb_m.len();
        pb_m[flip_idx % pb_len] ^= xor_mask;
        let _ = decode_posting_block(&pb_m);

        let mut bm = RoaringBitmap::new();
        bm.insert(7);
        let bb = encode_bitmap_block(&bm).unwrap();
        let mut bb_m = bb.clone();
        let bb_len = bb_m.len();
        bb_m[flip_idx % bb_len] ^= xor_mask;
        let _ = decode_bitmap_block(&bb_m);

        let db = encode_doc_store_block(&DocStoreBlock {
            start_doc_id: 0,
            docs: vec![StoredDocEntry {
                id: "x".into(),
                metadata: None,
                text: Some("hello world".into()),
                fields: None,
            }],
        })
        .unwrap();
        let mut db_m = db.clone();
        let db_len = db_m.len();
        db_m[flip_idx % db_len] ^= xor_mask;
        let _ = decode_doc_store_block(&db_m);
    }
}
