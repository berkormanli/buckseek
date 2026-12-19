use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MIN_SUPPORTED_SPEC_VERSION: u32 = 1;
pub const SPEC_VERSION: u32 = 2;
pub const DEFAULT_BLOCK_SIZE_BYTES: usize = 65_536;
pub const DEFAULT_COMPACTION_THRESHOLD: usize = 16;
pub const DEFAULT_SMALL_SEGMENT_THRESHOLD: usize = 2_000;
pub const DEFAULT_WORKERS_CACHE_BYTES: usize = 25_165_824;
pub const DEFAULT_NATIVE_CACHE_BYTES: usize = 134_217_728;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Metric {
    Cosine,
    Dot,
    L2,
}

impl Default for Metric {
    fn default() -> Self {
        Self::Cosine
    }
}

impl Metric {
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Cosine => 0,
            Self::Dot => 1,
            Self::L2 => 2,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Cosine),
            1 => Some(Self::Dot),
            2 => Some(Self::L2),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quantization {
    Sq8,
    Bq1,
    Pq8,
    F16,
}

impl Default for Quantization {
    fn default() -> Self {
        Self::Sq8
    }
}

impl Quantization {
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Sq8 => 0,
            Self::Bq1 => 1,
            Self::Pq8 => 2,
            Self::F16 => 3,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Sq8),
            1 => Some(Self::Bq1),
            2 => Some(Self::Pq8),
            3 => Some(Self::F16),
            _ => None,
        }
    }
}

pub fn default_field_weights() -> BTreeMap<String, f32> {
    let mut m = BTreeMap::new();
    m.insert("title".to_string(), 3.0);
    m.insert("body".to_string(), 1.0);
    m.insert("text".to_string(), 1.0);
    m
}

/// Per-index text analyzer controlling locale-aware case folding and optional stemming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAnalyzer {
    /// Unicode lowercase only — no stemming. Safe for any language.
    #[serde(alias = "unicode", alias = "none", alias = "unicode_default")]
    Simple,
    /// ASCII lowercase + Porter-style English stemmer.
    #[serde(alias = "en", alias = "unicode_porter_v1", alias = "english_porter_v2")]
    English,
    /// Turkish-aware case folding (`İ`→`i`, `I`→`ı`, `I\u{0307}`→`i`) with no English stemming.
    #[serde(alias = "tr")]
    Turkish,
}

impl Default for TextAnalyzer {
    fn default() -> Self {
        Self::English
    }
}

impl TextAnalyzer {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "simple" | "unicode" | "none" | "unicode_default" => Some(Self::Simple),
            "english" | "en" | "unicode_porter_v1" | "english_porter_v2" => Some(Self::English),
            "turkish" | "tr" => Some(Self::Turkish),
            _ => None,
        }
    }

    pub fn tokenizer_name(self) -> &'static str {
        match self {
            Self::Simple => "unicode_simple_v2",
            Self::English => "english_porter_v2",
            Self::Turkish => "turkish_unicode_v2",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bm25Config {
    pub k1: f32,
    pub b: f32,
    pub tokenizer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzer: Option<TextAnalyzer>,
    #[serde(default = "default_field_weights")]
    pub field_weights: BTreeMap<String, f32>,
}

impl Default for Bm25Config {
    fn default() -> Self {
        Self::with_analyzer(TextAnalyzer::English)
    }
}

impl Bm25Config {
    pub fn with_analyzer(analyzer: TextAnalyzer) -> Self {
        Self {
            k1: 1.2,
            b: 0.75,
            tokenizer: analyzer.tokenizer_name().to_string(),
            analyzer: Some(analyzer),
            field_weights: default_field_weights(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatConfig {
    pub spec_version: u32,
    pub dimensions: usize,
    pub metric: Metric,
    pub vector_quantization: Quantization,
    pub bm25: Bm25Config,
    pub block_size_bytes: usize,
}

impl FormatConfig {
    pub fn new(dimensions: usize, metric: Metric, vector_quantization: Quantization) -> Self {
        Self {
            spec_version: SPEC_VERSION,
            dimensions,
            metric,
            vector_quantization,
            bm25: Bm25Config::default(),
            block_size_bytes: DEFAULT_BLOCK_SIZE_BYTES,
        }
    }

    pub fn with_analyzer(mut self, analyzer: TextAnalyzer) -> Self {
        self.bm25.analyzer = Some(analyzer);
        self.bm25.tokenizer = analyzer.tokenizer_name().to_string();
        self
    }

    /// Resolve effective analyzer, preserving legacy v1 `unicode_default` semantics.
    pub fn effective_analyzer(&self) -> TextAnalyzer {
        if let Some(a) = self.bm25.analyzer {
            return a;
        }
        if self.spec_version == 1 && self.bm25.tokenizer == "unicode_default" {
            return TextAnalyzer::Simple;
        }
        TextAnalyzer::English
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentMeta {
    pub id: String,
    pub key: String,
    pub doc_count: u32,
    pub dir_offset: u64,
    pub dir_len: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub spec_version: u32,
    pub generation: u64,
    pub total_docs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codebook_key: Option<String>,
    pub updated_at: u64,
    pub base_segments: Vec<SegmentMeta>,
    pub delta_segments: Vec<SegmentMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tombstones_key: Option<String>,
}

impl Manifest {
    pub fn empty(updated_at: u64) -> Self {
        Self {
            spec_version: SPEC_VERSION,
            generation: 0,
            total_docs: 0,
            codebook_key: None,
            updated_at,
            base_segments: Vec::new(),
            delta_segments: Vec::new(),
            tombstones_key: None,
        }
    }

    pub fn all_segments(&self) -> impl Iterator<Item = &SegmentMeta> {
        self.base_segments.iter().chain(self.delta_segments.iter())
    }
}

pub type MetadataMap = BTreeMap<String, serde_json::Value>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataMap>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum FusionMode {
    Rrf {
        #[serde(default = "default_rrf_k")]
        k: f32,
    },
    Weighted {
        #[serde(default)]
        alpha: f32,
    },
}

fn default_rrf_k() -> f32 {
    60.0
}

impl Default for FusionMode {
    fn default() -> Self {
        Self::Rrf { k: 60.0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<serde_json::Value>,
    #[serde(default = "default_top_k", rename = "topK")]
    pub top_k: usize,
    #[serde(default = "default_nprobe")]
    pub nprobe: usize,
    #[serde(default)]
    pub fusion: FusionMode,
    #[serde(default = "default_true", rename = "includeMetadata")]
    pub include_metadata: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fieldWeights")]
    pub field_weights: Option<BTreeMap<String, f32>>,
    #[serde(default = "default_true", rename = "prefixMatching")]
    pub prefix_matching: bool,
    #[serde(default = "default_fuzzy_max_edits", rename = "fuzzyMaxEdits")]
    pub fuzzy_max_edits: u8,
    #[serde(default = "default_true", rename = "includeSnippets")]
    pub include_snippets: bool,
}

fn default_top_k() -> usize {
    10
}

fn default_nprobe() -> usize {
    8
}

fn default_true() -> bool {
    true
}

fn default_fuzzy_max_edits() -> u8 {
    1
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            text: None,
            vector: None,
            filter: None,
            top_k: 10,
            nprobe: 8,
            fusion: FusionMode::default(),
            include_metadata: true,
            field_weights: None,
            prefix_matching: true,
            fuzzy_max_edits: 1,
            include_snippets: true,
        }
    }
}

impl SearchQuery {
    pub fn hybrid(text: impl Into<String>, vector: Vec<f32>) -> Self {
        Self {
            text: Some(text.into()),
            vector: Some(vector),
            ..Self::default()
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }

    pub fn vector(vector: Vec<f32>) -> Self {
        Self {
            vector: Some(vector),
            ..Self::default()
        }
    }

    pub fn top_k(mut self, k: usize) -> Self {
        self.top_k = k;
        self
    }

    pub fn nprobe(mut self, n: usize) -> Self {
        self.nprobe = n;
        self
    }

    pub fn filter(mut self, f: serde_json::Value) -> Self {
        self.filter = Some(f);
        self
    }

    pub fn fusion(mut self, fusion: FusionMode) -> Self {
        self.fusion = fusion;
        self
    }

    pub fn include_metadata(mut self, include: bool) -> Self {
        self.include_metadata = include;
        self
    }

    pub fn field_weights(mut self, weights: BTreeMap<String, f32>) -> Self {
        self.field_weights = Some(weights);
        self
    }

    pub fn prefix_matching(mut self, enabled: bool) -> Self {
        self.prefix_matching = enabled;
        self
    }

    pub fn fuzzy_max_edits(mut self, max_edits: u8) -> Self {
        self.fuzzy_max_edits = max_edits;
        self
    }

    pub fn include_snippets(mut self, include: bool) -> Self {
        self.include_snippets = include;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub score: f32,
    #[serde(skip_serializing_if = "Option::is_none", rename = "bm25Score")]
    pub bm25_score: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "vectorScore")]
    pub vector_score: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataMap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertResult {
    pub generation: u64,
    #[serde(rename = "segmentKey")]
    pub segment_key: String,
    #[serde(rename = "docsIndexed")]
    pub docs_indexed: usize,
    #[serde(rename = "totalDocs")]
    pub total_docs: u64,
    #[serde(default, rename = "compactionScheduled")]
    pub compaction_scheduled: bool,
    #[serde(default, rename = "needsCompaction")]
    pub needs_compaction: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteResult {
    pub generation: u64,
    #[serde(rename = "deletedCount")]
    pub deleted_count: usize,
    #[serde(rename = "tombstonesKey")]
    pub tombstones_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactResult {
    pub generation: u64,
    #[serde(rename = "baseSegmentKey")]
    pub base_segment_key: Option<String>,
    #[serde(rename = "totalDocs")]
    pub total_docs: u64,
    #[serde(rename = "reclaimedDocs")]
    pub reclaimed_docs: u64,
    #[serde(rename = "deletedObjects")]
    pub deleted_objects: usize,
    #[serde(rename = "retrainedCodebook")]
    pub retrained_codebook: bool,
}
