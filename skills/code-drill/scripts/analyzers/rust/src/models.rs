use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrillGraph {
    pub schema_version: String,
    pub metadata: DrillMetadata,
    pub definitions: BTreeMap<String, SymbolDefinition>,
    pub nodes: Vec<TreeNode>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrillMetadata {
    pub title: String,
    pub query: String,
    pub language: String,
    pub project_root: String,
    pub generated_at: String,
    pub summary: String,
    pub root_node_ids: Vec<String>,
    pub stats: DrillStats,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrillStats {
    pub definition_count: usize,
    pub node_count: usize,
    pub analyzed_file_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolDefinition {
    pub symbol_id: String,
    pub name: String,
    pub containing_type: String,
    pub short_type: String,
    pub containing_type_symbol_id: Option<String>,
    pub signature: String,
    pub kind: String,
    pub modifiers: Vec<String>,
    pub implemented_interfaces: Vec<String>,
    pub overrides_symbol: Option<String>,
    pub language: String,
    pub file_path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub code: String,
    pub summary: String,
    pub category: String,
    pub call_sites: Vec<CallSiteInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSiteInfo {
    pub call_site_id: String,
    pub link_kind: String,
    pub line: usize,
    pub relative_line: usize,
    pub column: usize,
    pub end_column: usize,
    pub callee_text: String,
    pub expression_text: String,
    pub declared_symbol: String,
    pub dispatch_kind: String,
    pub target_symbol_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_member_lines: Option<BTreeMap<String, usize>>,
    pub edge_note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub node_id: String,
    pub symbol_id: String,
    pub parent_node_id: Option<String>,
    pub via_call_site_id: Option<String>,
    pub link_kind: String,
    pub via_line: Option<usize>,
    pub via_callee_text: Option<String>,
    pub highlight_line: Option<usize>,
    pub dispatch_kind: String,
    pub declared_symbol: Option<String>,
    pub implementation_index: usize,
    pub implementation_count: usize,
    pub depth: usize,
    pub is_duplicate: bool,
    pub is_cycle: bool,
    pub primary_node_id: Option<String>,
    pub initially_collapsed: bool,
    pub edge_note: String,
    pub child_node_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub project_root: String,
    pub query: String,
    pub matches: Vec<SearchMatchItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatchItem {
    pub symbol_id: String,
    pub kind: String,
    pub name: String,
    pub full_name: String,
    pub signature: String,
    pub file_path: String,
    pub line: usize,
}
