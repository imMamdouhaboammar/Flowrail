use flowrail_core::graph::{CodebaseGraph, NodeRole, SemanticNode};
use flowrail_mcp::tools::CorridorMcpEngine;
use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "{}_{}_{}",
            prefix,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn test_mcp_tools_lifecycle() {
    let guard = TempDirGuard::new("flowrail_mcp_test");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src/checkout")).unwrap();

    let file_path = "src/checkout/checkout.controller.ts";
    let abs_path = temp_dir.join(file_path);
    let original_code = r#"export class CheckoutController {
    processCheckout(): void {
        console.log("processing");
    }
}
"#;
    fs::write(&abs_path, original_code).unwrap();

    let mut graph = CodebaseGraph::new();
    let symbol_id = format!("{}#CheckoutController.processCheckout", file_path);
    graph.upsert_node(SemanticNode {
        symbol_id: symbol_id.clone(),
        display_name: "CheckoutController.processCheckout".to_string(),
        file_path: file_path.to_string(),
        byte_range: (0, 100),
        line_range: (1, 5),
        role: NodeRole::EntryGate,
        signature_hash: "hash_init".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);

    // 1. Discover entrypoints with fuzzy search and badges
    let disc_res = engine
        .dispatch_tool(
            "corridor_discover_entrypoints",
            &json!({
                "query": "checkout"
            }),
        )
        .unwrap();
    assert!(disc_res.contains("CheckoutController.processCheckout"));
    assert!(disc_res.contains("git_badge"));

    // 1.5 Find symbols with typo tolerance
    let find_res = engine
        .dispatch_tool(
            "corridor_find_symbols",
            &json!({
                "query": "Chekout"
            }),
        )
        .unwrap();
    assert!(find_res.contains("CheckoutController"));

    // 2. Open corridor
    let open_res = engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": symbol_id,
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();
    assert!(open_res.contains("cor_"));
    assert!(open_res.contains("active_gate_index\": 0"));

    // 2.5 Grep inside active corridor
    let grep_res = engine
        .dispatch_tool(
            "corridor_grep",
            &json!({
                "query": "processCheckout",
                "scope": "corridor"
            }),
        )
        .unwrap();
    assert!(grep_res.contains("total_matches\": 1"));
    assert!(grep_res.contains("formatted_text"));

    // 3. Inspect Gate 0 (normal and compact)
    let inspect_res = engine
        .dispatch_tool(
            "corridor_inspect_gate",
            &json!({
                "gate_index": 0
            }),
        )
        .unwrap();
    assert!(inspect_res.contains("CheckoutController"));

    let inspect_compact = engine
        .dispatch_tool(
            "corridor_inspect_gate",
            &json!({
                "gate_index": 0,
                "compact": true
            }),
        )
        .unwrap();
    assert!(inspect_compact.contains("compact_token_optimized"));

    // 4. Propose edit
    let proposed_code = r#"export class CheckoutController {
    processCheckout(): void {
        console.log("processing with flowrail");
    }
}
"#;
    let edit_res = engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": proposed_code
            }),
        )
        .unwrap();
    assert!(edit_res.contains("diagnostics_clean\": true"));

    // 5. Advance gate
    let adv_res = engine
        .dispatch_tool("corridor_advance_gate", &json!({}))
        .unwrap();
    assert!(adv_res.contains("Completed"));

    // 6. Rollback to Gate 0
    let rb_res = engine
        .dispatch_tool(
            "corridor_abort_or_rollback",
            &json!({
                "to_gate_index": 0
            }),
        )
        .unwrap();
    assert!(rb_res.contains("rolled_back_to_gate\": 0"));

    let restored = fs::read_to_string(&abs_path).unwrap();
    assert_eq!(restored, original_code);
}

#[test]
fn test_propose_edit_out_of_order_rejects_without_disk_mutation() {
    let guard = TempDirGuard::new("flowrail_mcp_out_of_order");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let file0 = "src/gate0.ts";
    let file1 = "src/gate1.ts";
    let original_gate1 = "export const gate1 = 'original';\n";
    fs::write(temp_dir.join(file0), "export const gate0 = 'g0';\n").unwrap();
    fs::write(temp_dir.join(file1), original_gate1).unwrap();

    let mut graph = CodebaseGraph::new();
    let idx0 = graph.upsert_node(SemanticNode {
        symbol_id: "src/gate0.ts#gate0".to_string(),
        display_name: "gate0".to_string(),
        file_path: file0.to_string(),
        byte_range: (0, 30),
        line_range: (1, 2),
        role: NodeRole::EntryGate,
        signature_hash: "h0".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    let idx1 = graph.upsert_node(SemanticNode {
        symbol_id: "src/gate1.ts#gate1".to_string(),
        display_name: "gate1".to_string(),
        file_path: file1.to_string(),
        byte_range: (0, 30),
        line_range: (1, 2),
        role: NodeRole::BusinessLogic,
        signature_hash: "h1".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    graph.add_edge(
        idx0,
        idx1,
        flowrail_core::graph::SemanticEdge {
            kind: flowrail_core::graph::EdgeKind::Calls,
            call_site_line: 1,
            is_dynamic_trace: false,
            confidence: flowrail_core::graph::EdgeConfidence::Extracted,
        },
    );

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);

    // Open corridor (Gate 0 active, Gate 1 locked)
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": "src/gate0.ts#gate0",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // Propose edit to Gate 1 (out of order!)
    let res = engine.dispatch_tool(
        "corridor_propose_edit",
        &json!({
            "gate_index": 1,
            "new_file_content": "export const gate1 = 'MUTATED_CORRUPTED';\n"
        }),
    );

    assert!(res.is_err(), "Out of order propose edit must be rejected");
    let err_str = res.err().unwrap().to_string();
    assert!(err_str.contains("OUT_OF_ORDER_EDIT") || err_str.contains("LOCKED"));

    // Verify disk was NOT mutated
    let content_on_disk = fs::read_to_string(temp_dir.join(file1)).unwrap();
    assert_eq!(
        content_on_disk, original_gate1,
        "File on disk must NOT be overwritten when out-of-order edit is rejected"
    );
}

#[test]
fn test_rollback_forward_target_rejected_via_mcp() {
    let guard = TempDirGuard::new("flowrail_mcp_forward_rollback");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let files = ["src/gate0.ts", "src/gate1.ts", "src/gate2.ts"];
    for (i, f) in files.iter().enumerate() {
        fs::write(
            temp_dir.join(f),
            format!("export const g{} = 'original';\n", i),
        )
        .unwrap();
    }

    let mut graph = CodebaseGraph::new();
    let mut prev_idx = None;
    for (i, f) in files.iter().enumerate() {
        let idx = graph.upsert_node(SemanticNode {
            symbol_id: format!("{}#g{}", f, i),
            display_name: format!("g{}", i),
            file_path: f.to_string(),
            byte_range: (0, 30),
            line_range: (1, 2),
            role: if i == 0 {
                NodeRole::EntryGate
            } else {
                NodeRole::BusinessLogic
            },
            signature_hash: format!("h{}", i),
            mutates_domain_state: false,
            is_exported: true,
        });
        if let Some(p) = prev_idx {
            graph.add_edge(
                p,
                idx,
                flowrail_core::graph::SemanticEdge {
                    kind: flowrail_core::graph::EdgeKind::Calls,
                    call_site_line: 1,
                    is_dynamic_trace: false,
                    confidence: flowrail_core::graph::EdgeConfidence::Extracted,
                },
            );
        }
        prev_idx = Some(idx);
    }

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": "src/gate0.ts#g0",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // Forward rollback to gate 2 from gate 0 must be rejected and change nothing.
    let res = engine.dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 2 }));
    assert!(res.is_err(), "Forward rollback via MCP must be rejected");
    let err_str = res.err().unwrap().to_string();
    assert!(
        err_str.contains("FORWARD_ROLLBACK"),
        "Error must cite FORWARD_ROLLBACK: {}",
        err_str
    );

    // One step forward is still forward.
    let res = engine.dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 1 }));
    assert!(res.is_err(), "Rollback one gate forward must be rejected");

    // Session is intact: gate 0 is still active and a current-target rollback works.
    engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export const g0 = 'edited';\n"
            }),
        )
        .unwrap();
    let rb_res = engine
        .dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 0 }))
        .unwrap();
    assert!(rb_res.contains("rolled_back_to_gate\": 0"));
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/gate0.ts")).unwrap(),
        "export const g0 = 'original';\n"
    );
}

#[test]
fn test_rollback_newly_created_file_deletes_file() {
    let guard = TempDirGuard::new("flowrail_mcp_new_file_rollback");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let new_file = "src/newly_created.ts";
    let abs_new_file = temp_dir.join(new_file);
    assert!(!abs_new_file.exists());

    let mut graph = CodebaseGraph::new();
    graph.upsert_node(SemanticNode {
        symbol_id: "src/newly_created.ts#NewSymbol".to_string(),
        display_name: "NewSymbol".to_string(),
        file_path: new_file.to_string(),
        byte_range: (0, 30),
        line_range: (1, 2),
        role: NodeRole::EntryGate,
        signature_hash: "h_new".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": "src/newly_created.ts#NewSymbol",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // Propose edit that creates the new file
    engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export const NewSymbol = 42;\n"
            }),
        )
        .unwrap();

    assert!(abs_new_file.exists());

    // Rollback to gate 0
    engine
        .dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 0 }))
        .unwrap();

    // Newly created file must be deleted from disk, not left as empty file!
    assert!(
        !abs_new_file.exists(),
        "Rollback of newly created file must delete file from disk"
    );
}

#[test]
fn test_propose_edit_checkpoint_failure_aborts_without_disk_mutation() {
    let guard = TempDirGuard::new("flowrail_mcp_checkpoint_failure");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src/checkout")).unwrap();

    let file_path = "src/checkout/checkout.controller.ts";
    let abs_path = temp_dir.join(file_path);
    let original_code = r#"export class CheckoutController {
    processCheckout(): void {
        console.log("processing");
    }
}
"#;
    fs::write(&abs_path, original_code).unwrap();

    let mut graph = CodebaseGraph::new();
    let symbol_id = format!("{}#CheckoutController.processCheckout", file_path);
    graph.upsert_node(SemanticNode {
        symbol_id: symbol_id.clone(),
        display_name: "CheckoutController.processCheckout".to_string(),
        file_path: file_path.to_string(),
        byte_range: (0, 100),
        line_range: (1, 5),
        role: NodeRole::EntryGate,
        signature_hash: "hash_init".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": symbol_id,
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // Block journal persistence: the state file path is occupied by a directory.
    let state_file = temp_dir.join(".corridor/active_session.json");
    let _ = fs::remove_file(&state_file);
    fs::create_dir_all(&state_file).unwrap();

    let proposed_code = r#"export class CheckoutController {
    processCheckout(): void {
        console.log("processing with flowrail");
    }
}
"#;
    let res = engine.dispatch_tool(
        "corridor_propose_edit",
        &json!({
            "gate_index": 0,
            "new_file_content": proposed_code
        }),
    );

    assert!(
        res.is_err(),
        "Propose edit must fail when its rollback checkpoint cannot be persisted"
    );
    let err_str = res.err().unwrap().to_string();
    assert!(
        err_str.contains("CHECKPOINT_PERSISTENCE_FAILED"),
        "Error must cite CHECKPOINT_PERSISTENCE_FAILED: {}",
        err_str
    );

    assert!(
        engine.session.as_ref().unwrap().checkpoints.is_empty(),
        "a rejected proposal must not publish in-memory verification evidence"
    );
    assert_eq!(
        engine
            .session
            .as_ref()
            .unwrap()
            .current_gate_index()
            .unwrap(),
        0
    );

    // The working tree must be untouched: no unjournaled mutation may leak to disk.
    let content_on_disk = fs::read_to_string(&abs_path).unwrap();
    assert_eq!(
        content_on_disk, original_code,
        "File on disk must NOT be overwritten when checkpoint persistence fails"
    );

    // Unblock persistence and retry: the identical edit succeeds deterministically.
    fs::remove_dir_all(&state_file).unwrap();
    let retry_res = engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": proposed_code
            }),
        )
        .unwrap();
    assert!(retry_res.contains("diagnostics_clean\": true"));
    assert_eq!(fs::read_to_string(&abs_path).unwrap(), proposed_code);

    // The durable journal now holds the checkpoint with the original bytes,
    // so a restart can recover the pre-edit state.
    let journal: Value = serde_json::from_str(&fs::read_to_string(&state_file).unwrap()).unwrap();
    assert_eq!(
        journal["checkpoints"]["0"]["original_content"],
        json!(original_code),
        "Persisted checkpoint must preserve the original content"
    );
    assert_eq!(
        journal["checkpoints"]["0"]["file_path"],
        json!(file_path),
        "Persisted checkpoint must name the mutated file"
    );
}

#[test]
fn test_propose_edit_unreadable_original_rejects_and_preserves_bytes() {
    let guard = TempDirGuard::new("flowrail_mcp_unreadable");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src/checkout")).unwrap();

    let file_path = "src/checkout/checkout.controller.ts";
    let abs_path = temp_dir.join(file_path);
    let original_bytes: Vec<u8> = b"export class CheckoutController {}\n\xff\xfe\x00".to_vec();
    fs::write(&abs_path, &original_bytes).unwrap();

    let mut graph = CodebaseGraph::new();
    let symbol_id = format!("{}#CheckoutController.processCheckout", file_path);
    graph.upsert_node(SemanticNode {
        symbol_id: symbol_id.clone(),
        display_name: "CheckoutController.processCheckout".to_string(),
        file_path: file_path.to_string(),
        byte_range: (0, 100),
        line_range: (1, 5),
        role: NodeRole::EntryGate,
        signature_hash: "hash_init".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": symbol_id,
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    let edit_res = engine.dispatch_tool(
        "corridor_propose_edit",
        &json!({
            "gate_index": 0,
            "new_file_content": "export class CheckoutController { /* replaced */ }\n"
        }),
    );
    assert!(
        edit_res.is_err(),
        "propose_edit on an unreadable original must be rejected, got: {:?}",
        edit_res
    );
    assert_eq!(
        fs::read(&abs_path).unwrap(),
        original_bytes,
        "original bytes must be untouched after a rejected propose_edit"
    );
}

#[test]
fn test_mcp_artifact_export_and_enrichment() {
    let guard = TempDirGuard::new("flowrail_mcp_art");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let file_path = "src/service.ts";
    let abs_path = temp_dir.join(file_path);
    fs::write(&abs_path, "export class OrderService {}\n").unwrap();

    let mut graph = CodebaseGraph::new();
    let symbol_id = format!("{}#OrderService", file_path);
    graph.upsert_node(SemanticNode {
        symbol_id: symbol_id.clone(),
        display_name: "OrderService".to_string(),
        file_path: file_path.to_string(),
        byte_range: (0, 30),
        line_range: (1, 2),
        role: NodeRole::EntryGate,
        signature_hash: "hash_order".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);

    // 1. Open corridor
    let open_res = engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": symbol_id,
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();
    assert!(open_res.contains("artifact_id"));
    assert!(open_res.contains("artifact_file"));

    // Check that artifact was automatically saved to workspace
    let latest_artifact = temp_dir.join(".flowrail/artifacts/latest.json");
    assert!(
        latest_artifact.exists(),
        "latest.json must be auto-generated"
    );

    // 2. Export artifact tool
    let export_res = engine
        .dispatch_tool("corridor_export_artifact", &json!({ "save_to_disk": true }))
        .unwrap();
    assert!(export_res.contains("clean_json_artifact"));
    assert!(export_res.contains("flowrail.artifact.v1"));

    // 3. Enrich artifact tool with valid ADHD/anti-slop payload
    let enrich_res = engine
        .dispatch_tool(
            "corridor_enrich_artifact",
            &json!({
                "enrichment": {
                    "status": "Enriched",
                    "human_readable_summary": "OrderService read flow corridor",
                    "adhd_view": {
                        "headline_action": "Inspect `src/service.ts` line 1 for OrderService contract.",
                        "state_anchor": "Gate 0 of 1 unlocked. Corridor active.",
                        "estimated_duration": "3 minutes",
                        "bounded_steps": [
                            "1. Inspect OrderService in `src/service.ts`",
                            "2. Complete corridor read flow"
                        ],
                        "visible_wins": [
                            "Zero external contagion in OrderService"
                        ],
                        "terminal_action": "Open `src/service.ts` and inspect.",
                        "error_diagnostic": null
                    },
                    "anti_slop_contract": {
                        "grounded_symbols": [symbol_id],
                        "grounded_files": [file_path],
                        "tangent_free": true,
                        "zero_conversational_fluff": true,
                        "direct_payload": true,
                        "validation_passed": false
                    },
                    "enrichment_timestamp": null
                }
            }),
        )
        .unwrap();

    assert!(enrich_res.contains("ENRICHMENT_VERIFIED_AND_APPLIED"));
    assert!(enrich_res.contains("Inspect `src/service.ts` line 1"));
}

#[test]
fn test_mcp_grep_regex_and_literal_modes() {
    let guard = TempDirGuard::new("flowrail_mcp_grep_modes");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    fs::write(
        temp_dir.join("src/sample.ts"),
        "alpha foo omega\nbeta bar gamma\nliteral foo|bar line\n",
    )
    .unwrap();

    let graph = CodebaseGraph::new();
    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);

    // Regex mode: alternation matches every line containing foo or bar.
    let regex_res = engine
        .dispatch_tool(
            "corridor_grep",
            &json!({
                "query": "foo|bar",
                "scope": "workspace",
                "mode": "regex"
            }),
        )
        .unwrap();
    let regex_json: Value = serde_json::from_str(&regex_res).unwrap();
    assert_eq!(regex_json["total_matches"], 3);
    assert_eq!(regex_json["mode"], "regex");

    // Default literal mode: only the line with the exact pipe text matches.
    let literal_res = engine
        .dispatch_tool(
            "corridor_grep",
            &json!({
                "query": "foo|bar",
                "scope": "workspace"
            }),
        )
        .unwrap();
    let literal_json: Value = serde_json::from_str(&literal_res).unwrap();
    assert_eq!(literal_json["total_matches"], 1);
    assert_eq!(literal_json["mode"], "literal");

    // Malformed regex surfaces an actionable error instead of silent literal fallback.
    let bad_regex = engine.dispatch_tool(
        "corridor_grep",
        &json!({
            "query": "foo(",
            "scope": "workspace",
            "mode": "regex"
        }),
    );
    let err = bad_regex.expect_err("malformed regex must error");
    assert!(format!("{err}").contains("Invalid regex"), "got: {err}");

    // Unknown mode is rejected.
    let bad_mode = engine.dispatch_tool(
        "corridor_grep",
        &json!({
            "query": "foo",
            "scope": "workspace",
            "mode": "fuzzy"
        }),
    );
    assert!(bad_mode.is_err());
}

#[test]
fn test_mcp_borrowed_patterns_confidence_detail_level_and_def_first() {
    let temp_dir = std::env::temp_dir().join(format!(
        "flowrail_borrowed_test_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let mut graph = CodebaseGraph::new();
    let idx0 = graph.add_node(SemanticNode {
        symbol_id: "src/api.ts#handler".to_string(),
        display_name: "handler".to_string(),
        file_path: "src/api.ts".to_string(),
        byte_range: (0, 50),
        line_range: (1, 10),
        role: flowrail_core::graph::NodeRole::EntryGate,
        signature_hash: "hash_entry".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    let idx1 = graph.add_node(SemanticNode {
        symbol_id: "src/service.ts#Service".to_string(),
        display_name: "Service".to_string(),
        file_path: "src/service.ts".to_string(),
        byte_range: (0, 100),
        line_range: (1, 20),
        role: flowrail_core::graph::NodeRole::ContractDefinition,
        signature_hash: "hash_service".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    // External dynamic dependent with Ambiguous confidence
    let idx_ext = graph.add_node(SemanticNode {
        symbol_id: "src/event_bus.ts#emit".to_string(),
        display_name: "emit".to_string(),
        file_path: "src/event_bus.ts".to_string(),
        byte_range: (0, 30),
        line_range: (1, 5),
        role: flowrail_core::graph::NodeRole::BusinessLogic,
        signature_hash: "hash_bus".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    graph.add_edge(
        idx0,
        idx1,
        flowrail_core::graph::SemanticEdge {
            kind: flowrail_core::graph::EdgeKind::Calls,
            call_site_line: 5,
            is_dynamic_trace: false,
            confidence: flowrail_core::graph::EdgeConfidence::Extracted,
        },
    );
    graph.add_edge(
        idx_ext,
        idx1,
        flowrail_core::graph::SemanticEdge {
            kind: flowrail_core::graph::EdgeKind::Calls,
            call_site_line: 2,
            is_dynamic_trace: true,
            confidence: flowrail_core::graph::EdgeConfidence::Ambiguous,
        },
    );

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);

    // 1. Verify Definition-First Quick Location in find_symbols and PageRank in discover_entrypoints
    let symbols_res = engine
        .dispatch_tool("flowrail_find_symbols", &json!({ "query": "handler" }))
        .unwrap();
    let symbols_json: Value = serde_json::from_str(&symbols_res).unwrap();
    assert_eq!(symbols_json["symbols"][0]["def_location"], "src/api.ts:1");
    assert_eq!(symbols_json["symbols"][0]["is_definition"], true);

    let ep_res = engine
        .dispatch_tool(
            "flowrail_discover_entrypoints",
            &json!({ "query": "handler" }),
        )
        .unwrap();
    let ep_json: Value = serde_json::from_str(&ep_res).unwrap();
    assert!(ep_json["entrypoints"][0].get("pagerank_score").is_some());

    // 2. Verify detail_level="minimal" and max_depth in open
    let open_res = engine
        .dispatch_tool(
            "flowrail_open",
            &json!({
                "entry_symbol": "src/api.ts#handler",
                "intent": "READ_FLOW",
                "detail_level": "minimal",
                "max_depth": 2
            }),
        )
        .unwrap();
    let open_json: Value = serde_json::from_str(&open_res).unwrap();
    assert!(open_json["built_at_commit"].is_null() || open_json["built_at_commit"].is_string());
    assert_eq!(open_json["roadmap"][0]["status"], "Unlocked");
    assert!(open_json.get("co_changed_files_warning").is_some());

    // 3. Verify detail_level="minimal" in inspect_gate and Ambiguous Edge Confidence
    let inspect_res = engine
        .dispatch_tool(
            "flowrail_inspect_gate",
            &json!({
                "gate_index": 0,
                "detail_level": "minimal"
            }),
        )
        .unwrap();
    let inspect_json: Value = serde_json::from_str(&inspect_res).unwrap();
    assert_eq!(inspect_json["mode"], "compact_token_optimized");
    assert!(inspect_json.get("code_slice").is_none());

    // 4. Verify contract_delta_kind on propose_edit
    let propose_res = engine
        .dispatch_tool(
            "flowrail_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export function handler(): void {}"
            }),
        )
        .unwrap();
    let propose_json: Value = serde_json::from_str(&propose_res).unwrap();
    assert!(propose_json.get("contract_delta_kind").is_some());

    let _ = fs::remove_dir_all(temp_dir);
}

fn two_entry_engine(temp_dir: &std::path::Path) -> CorridorMcpEngine {
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    fs::write(
        temp_dir.join("src/a.ts"),
        "export function alpha(): string {\n    return 'a';\n}\n",
    )
    .unwrap();
    fs::write(
        temp_dir.join("src/b.ts"),
        "export function beta(): string {\n    return 'b';\n}\n",
    )
    .unwrap();

    let mut graph = CodebaseGraph::new();
    for (file, name) in [("src/a.ts", "alpha"), ("src/b.ts", "beta")] {
        graph.upsert_node(SemanticNode {
            symbol_id: format!("{}#{}", file, name),
            display_name: name.to_string(),
            file_path: file.to_string(),
            byte_range: (0, 30),
            line_range: (1, 3),
            role: NodeRole::EntryGate,
            signature_hash: format!("h_{}", name),
            mutates_domain_state: false,
            is_exported: true,
        });
    }
    CorridorMcpEngine::new(temp_dir.to_path_buf(), graph, false)
}

#[test]
fn test_second_open_rejected_while_checkpoints_outstanding() {
    let guard = TempDirGuard::new("flowrail_mcp_open_conflict");
    let temp_dir = guard.path().to_path_buf();
    let mut engine = two_entry_engine(&temp_dir);

    // Open corridor A and apply an edit (checkpoint recorded, file mutated on disk)
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({ "entry_symbol": "src/a.ts#alpha", "intent": "READ_FLOW" }),
        )
        .unwrap();
    engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export function alpha(): string {\n    return 'a-edited';\n}\n"
            }),
        )
        .unwrap();

    let state_file = temp_dir.join(".corridor/active_session.json");
    let state_bytes_before = fs::read(&state_file).unwrap();
    let edited_bytes_before = fs::read(temp_dir.join("src/a.ts")).unwrap();

    // Second open must be rejected while the first session has outstanding checkpoints
    let res = engine.dispatch_tool(
        "corridor_open",
        &json!({ "entry_symbol": "src/b.ts#beta", "intent": "READ_FLOW" }),
    );
    assert!(
        res.is_err(),
        "Opening a new corridor must not silently discard an active edit session"
    );
    assert!(
        res.err()
            .unwrap()
            .to_string()
            .contains("ACTIVE_SESSION_CONFLICT"),
        "Rejection must name the active-session conflict"
    );

    // The rejection leaves the first session's persisted state and edited file untouched
    assert_eq!(fs::read(&state_file).unwrap(), state_bytes_before);
    assert_eq!(
        fs::read(temp_dir.join("src/a.ts")).unwrap(),
        edited_bytes_before
    );

    // First session remains recoverable: rollback still restores the original bytes
    engine
        .dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 0 }))
        .unwrap();
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/a.ts")).unwrap(),
        "export function alpha(): string {\n    return 'a';\n}\n"
    );
}

#[test]
fn test_second_open_allowed_without_outstanding_checkpoints() {
    let guard = TempDirGuard::new("flowrail_mcp_open_transitions");
    let temp_dir = guard.path().to_path_buf();
    let mut engine = two_entry_engine(&temp_dir);

    // Open with no edits recorded: nothing to lose, replacement is allowed
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({ "entry_symbol": "src/a.ts#alpha", "intent": "READ_FLOW" }),
        )
        .unwrap();
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({ "entry_symbol": "src/b.ts#beta", "intent": "READ_FLOW" }),
        )
        .unwrap();

    // Complete the second session: a completed session may be replaced
    engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export function beta(): string {\n    return 'b-edited';\n}\n"
            }),
        )
        .unwrap();
    let adv = engine
        .dispatch_tool("corridor_advance_gate", &json!({}))
        .unwrap();
    assert!(adv.contains("Completed"));
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({ "entry_symbol": "src/a.ts#alpha", "intent": "READ_FLOW" }),
        )
        .unwrap();

    // Roll the third session fully back: a rolled-back session may be replaced
    engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export function alpha(): string {\n    return 'a-edited';\n}\n"
            }),
        )
        .unwrap();
    engine
        .dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 0 }))
        .unwrap();
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({ "entry_symbol": "src/b.ts#beta", "intent": "READ_FLOW" }),
        )
        .unwrap();
}

#[test]
fn test_propose_edit_dry_run_targeted_edits_diff_and_diagnostics_scope() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_mcp_dry_run_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let original = "export function greet(name: string): string {\n    return name;\n}\n";
    let target_file = temp_dir.join("src/greet.ts");
    fs::write(&target_file, original).unwrap();

    let mut graph = CodebaseGraph::new();
    graph.upsert_node(SemanticNode {
        symbol_id: "src/greet.ts#greet".to_string(),
        display_name: "greet".to_string(),
        file_path: "src/greet.ts".to_string(),
        byte_range: (0, original.len()),
        line_range: (1, 3),
        role: NodeRole::EntryGate,
        signature_hash: "h1".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);
    engine
        .dispatch_tool(
            "flowrail_open",
            &json!({
                "entry_symbol": "src/greet.ts#greet",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // 1. Dry-run with targeted edits[] must NOT mutate disk
    let dry_res = engine
        .dispatch_tool(
            "flowrail_propose_edit",
            &json!({
                "gate_index": 0,
                "dry_run": true,
                "edits": [
                    {
                        "old_text": "greet(name: string)",
                        "new_text": "greet(name: string, title: string)"
                    }
                ]
            }),
        )
        .unwrap();
    let dry_json: Value = serde_json::from_str(&dry_res).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["is_breaking"], true);
    assert_eq!(dry_json["typecheck_ran"], false);
    assert_eq!(dry_json["diagnostics_scope"], "syntax_only");
    assert!(
        dry_json["warning"]
            .as_str()
            .unwrap()
            .contains("typecheck_ran=false")
    );
    assert!(
        dry_json["diff"]
            .as_str()
            .unwrap()
            .contains("+export function greet(name: string, title: string): string {")
    );
    assert_eq!(
        fs::read_to_string(&target_file).unwrap(),
        original,
        "dry_run must not write to disk"
    );

    // 2. Non-dry-run with targeted edits[] must apply to disk
    let apply_res = engine
        .dispatch_tool(
            "flowrail_propose_edit",
            &json!({
                "gate_index": 0,
                "edits": [
                    {
                        "old_text": "greet(name: string)",
                        "new_text": "greet(name: string, title: string)"
                    }
                ]
            }),
        )
        .unwrap();
    let apply_json: Value = serde_json::from_str(&apply_res).unwrap();
    assert_eq!(apply_json["dry_run"], false);
    assert!(
        fs::read_to_string(&target_file)
            .unwrap()
            .contains("title: string")
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

/// Locates a real TypeScript install for the full-typecheck fixture: the
/// ecommerce fixture's pinned devDependency, an explicit override, or a
/// global npm install. Returns None when no real tsc is available.
fn locate_typescript() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("FLOWRAIL_TEST_TYPESCRIPT_DIR") {
        let p = PathBuf::from(dir);
        if p.join("bin/tsc").exists() {
            return Some(p);
        }
    }
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/Flowrail-Full-Specs/fixtures/ecommerce-trap/node_modules/typescript");
    if fixture.join("bin/tsc").exists() {
        return Some(fixture);
    }
    if let Ok(out) = std::process::Command::new("npm")
        .args(["root", "-g"])
        .output()
    {
        let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let p = PathBuf::from(root).join("typescript");
        if p.join("bin/tsc").exists() {
            return Some(p);
        }
    }
    None
}

/// Links the located TypeScript install into the fixture workspace so the
/// verifier's `npx tsc` resolves it locally without any network access.
fn link_typescript(workspace: &std::path::Path, ts_dir: &std::path::Path) {
    let bin_dir = workspace.join("node_modules/.bin");
    fs::create_dir_all(&bin_dir).unwrap();
    std::os::unix::fs::symlink(ts_dir, workspace.join("node_modules/typescript")).unwrap();
    std::os::unix::fs::symlink("../typescript/bin/tsc", bin_dir.join("tsc")).unwrap();
}

fn counter_fixture(guard: &TempDirGuard) -> (String, PathBuf) {
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    fs::write(
        temp_dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"target":"ES2022","lib":["ES2022"],"types":[]},"include":["src"]}"#,
    )
    .unwrap();
    let file_path = "src/counter.ts";
    let abs_path = temp_dir.join(file_path);
    fs::write(&abs_path, "export const count: number = 1;\n").unwrap();
    (file_path.to_string(), abs_path)
}

fn counter_engine(temp_dir: PathBuf, file_path: &str, full_typecheck: bool) -> CorridorMcpEngine {
    let mut graph = CodebaseGraph::new();
    graph.upsert_node(SemanticNode {
        symbol_id: format!("{}#count", file_path),
        display_name: "count".to_string(),
        file_path: file_path.to_string(),
        byte_range: (0, 32),
        line_range: (1, 1),
        role: NodeRole::EntryGate,
        signature_hash: "hash_init".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    let mut engine = CorridorMcpEngine::new(temp_dir, graph, full_typecheck);
    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": format!("{}#count", file_path),
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();
    engine
}

#[test]
fn test_full_typecheck_gate_verifies_proposed_bytes() {
    let Some(ts_dir) = locate_typescript() else {
        eprintln!(
            "SKIP: no real TypeScript install found (ecommerce fixture deps, \
             FLOWRAIL_TEST_TYPESCRIPT_DIR, or a global npm install)"
        );
        return;
    };
    let guard = TempDirGuard::new("flowrail_mcp_full_tsc");
    let (file_path, _abs_path) = counter_fixture(&guard);
    link_typescript(guard.path(), &ts_dir);
    let mut engine = counter_engine(guard.path().to_path_buf(), &file_path, true);

    // A syntax-valid edit with a semantic error (TS2322) must NOT be cleared
    // by the full-typecheck gate: the compiler has to see the proposed bytes,
    // not the valid file still on disk.
    let bad_res = engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export const count: number = 'wrong';\n"
            }),
        )
        .unwrap();
    let bad_json: Value = serde_json::from_str(&bad_res).unwrap();
    assert_eq!(bad_json["typecheck_ran"], true);
    assert_eq!(
        bad_json["diagnostics_clean"], false,
        "TS2322 candidate must not be reported clean: {}",
        bad_res
    );
    assert!(
        bad_json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d.as_str().unwrap().contains("TS2322")),
        "Diagnostics must carry the compiler's TS2322 for the proposed bytes: {}",
        bad_res
    );

    // The blocked gate cannot advance on the dirty verdict.
    assert!(
        engine
            .dispatch_tool("corridor_advance_gate", &json!({}))
            .is_err(),
        "Advance must refuse a gate with unresolved TS2322 diagnostics"
    );

    // A corrected edit is evaluated against its own bytes and clears the gate.
    let good_res = engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": "export const count: number = 2;\n"
            }),
        )
        .unwrap();
    let good_json: Value = serde_json::from_str(&good_res).unwrap();
    assert_eq!(
        good_json["diagnostics_clean"], true,
        "Corrected candidate must typecheck clean: {}",
        good_res
    );

    let adv_res = engine
        .dispatch_tool("corridor_advance_gate", &json!({}))
        .unwrap();
    assert!(adv_res.contains("Completed"));
}

#[test]
fn test_advance_rejects_verdict_when_file_changed_externally() {
    let guard = TempDirGuard::new("flowrail_mcp_stale_verdict");
    let (file_path, abs_path) = counter_fixture(&guard);
    let mut engine = counter_engine(guard.path().to_path_buf(), &file_path, false);

    let proposed = "export const count: number = 2;\n";
    let edit_res = engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": proposed
            }),
        )
        .unwrap();
    assert!(edit_res.contains("diagnostics_clean\": true"));

    // An external edit replaces the verified bytes: the stored clean verdict
    // was computed for other bytes and must not carry the gate.
    fs::write(&abs_path, "export const count: number = 3;\n").unwrap();
    let adv = engine.dispatch_tool("corridor_advance_gate", &json!({}));
    let err = adv.expect_err("Advance must reject a verdict recorded for different bytes");
    assert!(
        err.to_string().contains("STALE_VERDICT"),
        "Expected STALE_VERDICT error, got: {}",
        err
    );

    // Restoring the exact verified bytes makes the gate advancable again.
    fs::write(&abs_path, proposed).unwrap();
    let adv_res = engine
        .dispatch_tool("corridor_advance_gate", &json!({}))
        .unwrap();
    assert!(adv_res.contains("Completed"));
}

#[test]
fn test_propose_edit_insertion_diff_round_trip_coordinates() {
    let temp_dir =
        std::env::temp_dir().join(format!("flowrail_mcp_insert_diff_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("src")).unwrap();

    let original = "export function greet(name: string): string {\n    return name;\n}\n";
    let target_file = temp_dir.join("src/greet.ts");
    fs::write(&target_file, original).unwrap();

    let mut graph = CodebaseGraph::new();
    graph.upsert_node(SemanticNode {
        symbol_id: "src/greet.ts#greet".to_string(),
        display_name: "greet".to_string(),
        file_path: "src/greet.ts".to_string(),
        byte_range: (0, original.len()),
        line_range: (1, 3),
        role: NodeRole::EntryGate,
        signature_hash: "h1".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);
    engine
        .dispatch_tool(
            "flowrail_open",
            &json!({
                "entry_symbol": "src/greet.ts#greet",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // Pure insertion of one line after original line 1.
    let proposed = "export function greet(name: string): string {\n    const prefix = \"hi\";\n    return name;\n}\n";
    let args = json!({
        "gate_index": 0,
        "new_file_content": proposed
    });

    let mut dry_args = args.clone();
    dry_args["dry_run"] = json!(true);
    let dry_res = engine
        .dispatch_tool("flowrail_propose_edit", &dry_args)
        .unwrap();
    let dry_json: Value = serde_json::from_str(&dry_res).unwrap();
    let dry_diff = dry_json["diff"].as_str().unwrap();
    assert!(
        dry_diff.contains("@@ -1,0 +2,1 @@"),
        "pure insertion must encode the preceding-line count as the old start\ndiff:\n{dry_diff}"
    );
    assert_eq!(
        fs::read_to_string(&target_file).unwrap(),
        original,
        "dry_run must not write to disk"
    );

    let apply_res = engine
        .dispatch_tool("flowrail_propose_edit", &args)
        .unwrap();
    let apply_json: Value = serde_json::from_str(&apply_res).unwrap();
    assert_eq!(
        apply_json["diff"].as_str().unwrap(),
        dry_diff,
        "dry-run and applied edits must return the same diff for identical input"
    );
    assert_eq!(fs::read_to_string(&target_file).unwrap(), proposed);

    let _ = fs::remove_dir_all(&temp_dir);
}

fn two_gate_graph() -> CodebaseGraph {
    // Mirrors a SCIP-loaded graph: alpha calls beta within the same file.
    let mut graph = CodebaseGraph::new();
    let alpha = graph.upsert_node(SemanticNode {
        symbol_id: "src/flow.ts#alpha".to_string(),
        display_name: "alpha".to_string(),
        file_path: "src/flow.ts".to_string(),
        byte_range: (0, 52),
        line_range: (1, 3),
        role: NodeRole::EntryGate,
        signature_hash: "h_alpha".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    let beta = graph.upsert_node(SemanticNode {
        symbol_id: "src/flow.ts#beta".to_string(),
        display_name: "beta".to_string(),
        file_path: "src/flow.ts".to_string(),
        byte_range: (54, 105),
        line_range: (5, 7),
        role: NodeRole::BusinessLogic,
        signature_hash: "h_beta".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    });
    graph.add_edge(
        alpha,
        beta,
        flowrail_core::graph::SemanticEdge {
            kind: flowrail_core::graph::EdgeKind::Calls,
            call_site_line: 2,
            is_dynamic_trace: false,
            confidence: flowrail_core::graph::EdgeConfidence::Extracted,
        },
    );
    graph
}

const FLOW_V1: &str = "export function alpha(): number {\n    return beta();\n}\n\nexport function beta(): number {\n    return 1;\n}\n";

fn flow_v2_shifted() -> String {
    // 30 filler lines inserted above beta; gamma appended. beta moves 5 -> 36.
    let mut s = String::from("export function alpha(): number {\n    return beta();\n}\n\n");
    for i in 0..30 {
        s.push_str(&format!("// filler {}\n", i));
    }
    s.push_str("\nexport function beta(): number {\n    return 1;\n}\n\nexport function gamma(): number {\n    return 2;\n}\n");
    s
}

fn find_symbol_line_start(engine: &mut CorridorMcpEngine, query: &str) -> Option<u64> {
    let res = engine
        .dispatch_tool("corridor_find_symbols", &json!({ "query": query }))
        .unwrap();
    let parsed: Value = serde_json::from_str(&res).unwrap();
    parsed["symbols"]
        .as_array()
        .and_then(|syms| syms.iter().find(|s| s["display_name"] == query))
        .and_then(|s| s["line_range"][0].as_u64())
}

#[test]
fn test_external_edit_refreshes_symbol_ranges_and_membership() {
    let guard = TempDirGuard::new("flowrail_mcp_external_refresh");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let abs_path = temp_dir.join("src/flow.ts");
    fs::write(&abs_path, FLOW_V1).unwrap();

    let graph = ScipGraphBuilder::build_from_directory(&temp_dir).unwrap();
    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), graph, false);

    assert_eq!(find_symbol_line_start(&mut engine, "beta"), Some(5));

    // External change: no engine call writes this file.
    fs::write(&abs_path, flow_v2_shifted()).unwrap();

    assert_eq!(
        find_symbol_line_start(&mut engine, "beta"),
        Some(36),
        "moved symbol must report its current line range after an external edit"
    );
    assert_eq!(
        find_symbol_line_start(&mut engine, "gamma"),
        Some(40),
        "externally added symbol must become searchable"
    );

    // External removal: beta disappears entirely.
    fs::write(
        &abs_path,
        "export function alpha(): number {\n    return 0;\n}\n",
    )
    .unwrap();
    assert_eq!(
        find_symbol_line_start(&mut engine, "beta"),
        None,
        "externally removed symbol must not be served from the stale graph"
    );
}

#[test]
fn test_propose_edit_refreshes_later_gate_ranges() {
    let guard = TempDirGuard::new("flowrail_mcp_edit_refresh");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let abs_path = temp_dir.join("src/flow.ts");
    fs::write(&abs_path, FLOW_V1).unwrap();

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), two_gate_graph(), false);

    let open_res = engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": "src/flow.ts#alpha",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();
    let open_json: Value = serde_json::from_str(&open_res).unwrap();
    assert_eq!(
        open_json["gates_count"].as_u64(),
        Some(2),
        "corridor must contain alpha and beta gates: {}",
        open_res
    );

    // Accepted edit at Gate 0 inserts 30 lines above beta in the same file.
    engine
        .dispatch_tool(
            "corridor_propose_edit",
            &json!({
                "gate_index": 0,
                "new_file_content": flow_v2_shifted()
            }),
        )
        .unwrap();

    engine
        .dispatch_tool("corridor_advance_gate", &json!({}))
        .unwrap();

    let inspect_res = engine
        .dispatch_tool("corridor_inspect_gate", &json!({ "gate_index": 1 }))
        .unwrap();
    let inspect_json: Value = serde_json::from_str(&inspect_res).unwrap();
    assert_eq!(
        inspect_json["line_range"][0].as_u64(),
        Some(36),
        "gate 1 range must reflect the accepted edit, got: {}",
        inspect_res
    );
    assert!(
        inspect_json["code_slice"]
            .as_str()
            .unwrap_or("")
            .contains("export function beta"),
        "gate 1 slice must read beta's current source, got: {}",
        inspect_res
    );
}

#[test]
fn test_removed_gate_symbol_reports_stale_plan() {
    let guard = TempDirGuard::new("flowrail_mcp_stale_plan");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let abs_path = temp_dir.join("src/flow.ts");
    fs::write(&abs_path, FLOW_V1).unwrap();

    let mut engine = CorridorMcpEngine::new(temp_dir.clone(), two_gate_graph(), false);

    engine
        .dispatch_tool(
            "corridor_open",
            &json!({
                "entry_symbol": "src/flow.ts#alpha",
                "intent": "READ_FLOW"
            }),
        )
        .unwrap();

    // External edit removes beta, a symbol the active plan depends on.
    fs::write(
        &abs_path,
        "export function alpha(): number {\n    return 0;\n}\n",
    )
    .unwrap();

    let inspect = engine.dispatch_tool("corridor_inspect_gate", &json!({ "gate_index": 0 }));
    assert!(
        inspect.is_err(),
        "inspect must not serve a clean verdict from a stale plan"
    );
    assert!(
        inspect.err().unwrap().to_string().contains("STALE_PLAN"),
        "inspect error must report the stale plan explicitly"
    );

    let propose = engine.dispatch_tool(
        "corridor_propose_edit",
        &json!({
            "gate_index": 0,
            "new_file_content": "export function alpha(): number {\n    return 9;\n}\n"
        }),
    );
    assert!(
        propose.is_err() && propose.err().unwrap().to_string().contains("STALE_PLAN"),
        "propose_edit must refuse to plan a mutation on a stale plan"
    );

    // Rollback is the recovery path and must stay available on a stale plan.
    let rollback =
        engine.dispatch_tool("corridor_abort_or_rollback", &json!({ "to_gate_index": 0 }));
    assert!(
        rollback.is_ok(),
        "rollback must remain available on a stale plan: {:?}",
        rollback.err()
    );
}
