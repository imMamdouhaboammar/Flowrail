use flowrail_core::graph::{EdgeConfidence, EdgeKind, NodeRole, SemanticNode};
use flowrail_core::slicer::{
    BlastRadiusReport, BlastRiskLevel, CorridorGate, CorridorPlan, ExternalDependent, GateStatus,
    SliceIntent,
};
use flowrail_core::state::{CorridorSession, SessionPhase};
use std::fs;
use std::path::{Path, PathBuf};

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

fn single_gate_session(temp_dir: &Path, file_path: &str) -> CorridorSession {
    let node = SemanticNode {
        symbol_id: format!("{}#Thing", file_path),
        display_name: "Thing".to_string(),
        file_path: file_path.to_string(),
        byte_range: (0, 10),
        line_range: (1, 2),
        role: NodeRole::BusinessLogic,
        signature_hash: "hash_orig".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    };
    let gate = CorridorGate {
        gate_index: 0,
        status: GateStatus::Unlocked,
        node,
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    };
    let plan = CorridorPlan {
        corridor_id: "cor_test_snapshot".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: None,
        gates: vec![gate],
        pruned_nodes: Vec::new(),
    };
    CorridorSession::new(plan, temp_dir.to_path_buf())
}

#[test]
fn test_unreadable_original_rejects_edit_and_preserves_bytes() {
    let guard = TempDirGuard::new("flowrail_state_unreadable");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let file = temp_dir.join("src/binary.ts");
    let original_bytes: Vec<u8> = b"export const a = 1;\n\xff\xfe\x00".to_vec();
    fs::write(&file, &original_bytes).unwrap();

    let mut session = single_gate_session(&temp_dir, "src/binary.ts");

    let snapshot_err = session
        .get_or_snapshot_file(0, "src/binary.ts")
        .expect_err("snapshot of an unreadable file must error");
    assert!(
        snapshot_err.to_string().contains("SNAPSHOT_READ_FAILED"),
        "snapshot error must cite SNAPSHOT_READ_FAILED: {}",
        snapshot_err
    );

    let result = session.propose_gate_edit(
        0,
        "src/binary.ts",
        "export const a = 2;\n",
        "hash_new",
        false,
    );
    assert!(
        result.is_err(),
        "edit against an unreadable original must be rejected"
    );
    assert!(
        session.checkpoints.is_empty(),
        "no checkpoint may be recorded for a rejected edit"
    );
    assert_eq!(
        fs::read(&file).unwrap(),
        original_bytes,
        "original bytes must be untouched after a rejected edit"
    );
}

#[test]
fn test_snapshot_distinguishes_empty_file_from_missing_file() {
    let guard = TempDirGuard::new("flowrail_state_empty_vs_missing");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let empty_file = temp_dir.join("src/empty.ts");
    fs::write(&empty_file, "").unwrap();

    let mut session = single_gate_session(&temp_dir, "src/empty.ts");
    let (content, existed) = session
        .get_or_snapshot_file(0, "src/empty.ts")
        .expect("empty file snapshots cleanly");
    assert_eq!(content, "");
    assert!(
        existed,
        "an existing empty file must report file_existed_originally=true"
    );

    let (content, existed) = session
        .get_or_snapshot_file(0, "src/missing.ts")
        .expect("missing file snapshots cleanly");
    assert_eq!(content, "");
    assert!(
        !existed,
        "a missing file must report file_existed_originally=false"
    );

    // Editing the empty file works, and rollback restores an existing empty file (not a deletion).
    session
        .propose_gate_edit(
            0,
            "src/empty.ts",
            "export const a = 1;\n",
            "hash_new",
            false,
        )
        .expect("edit of an empty file should succeed");
    session
        .rollback_to_gate(0)
        .expect("rollback should succeed");
    assert!(
        empty_file.exists(),
        "rollback must restore the empty file, not delete it"
    );
    assert_eq!(fs::read(&empty_file).unwrap(), b"");
}

#[test]
fn test_state_machine_contagion_barrier_and_rollback() {
    let guard = TempDirGuard::new("flowrail_state_test");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src/tax")).unwrap();
    fs::create_dir_all(temp_dir.join("src/invoicing")).unwrap();

    let tax_file = temp_dir.join("src/tax/types.ts");
    let original_tax_code = "export interface TaxCalculationResult { vat: number; }\n";
    fs::write(&tax_file, original_tax_code).unwrap();

    let gate0_node = SemanticNode {
        symbol_id: "src/tax/types.ts#TaxCalculationResult".to_string(),
        display_name: "TaxCalculationResult".to_string(),
        file_path: "src/tax/types.ts".to_string(),
        byte_range: (0, 50),
        line_range: (1, 3),
        role: NodeRole::ContractDefinition,
        signature_hash: "hash_orig".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    };

    let ext_dep = ExternalDependent {
        symbol_id: "src/invoicing/invoice.ts#generateInvoice".to_string(),
        file_path: "src/invoicing/invoice.ts".to_string(),
        call_site_line: 10,
        edge_kind: EdgeKind::ReferencesType,
        confidence: EdgeConfidence::Extracted,
    };

    let gate0 = CorridorGate {
        gate_index: 0,
        status: GateStatus::Unlocked,
        node: gate0_node,
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport {
            contagion_index: 1,
            risk_level: BlastRiskLevel::Moderate,
            external_dependents: vec![ext_dep],
            has_ambiguous_dependents: false,
            co_changed_files: Vec::new(),
        },
    };

    let plan = CorridorPlan {
        corridor_id: "cor_test_1".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: Some("src/tax/types.ts#TaxCalculationResult".to_string()),
        gates: vec![gate0],
        pruned_nodes: Vec::new(),
    };

    let mut session = CorridorSession::new(plan, temp_dir.clone());
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // 1. Propose edit changing contract WITHOUT acknowledging blast radius
    let mutated_code = "export interface TaxCalculationResult { vat: number; total: number; }\n";
    session
        .propose_gate_edit(
            0,
            "src/tax/types.ts",
            mutated_code,
            "hash_mutated",
            false, // acknowledge_blast_radius = false
        )
        .expect("Propose edit should succeed");

    // Advancing gate MUST fail due to contagion barrier
    let advance_result = session.advance_gate();
    assert!(
        advance_result.is_err(),
        "Advancing without acknowledging blast radius must trigger contagion barrier"
    );
    let err_msg = advance_result.unwrap_err().to_string();
    assert!(
        err_msg.contains("CONTAGION_BARRIER"),
        "Error must cite CONTAGION_BARRIER: {}",
        err_msg
    );

    // 2. Propose edit WITH acknowledging blast radius
    session
        .propose_gate_edit(
            0,
            "src/tax/types.ts",
            mutated_code,
            "hash_mutated",
            true, // acknowledge_blast_radius = true
        )
        .expect("Propose edit should succeed");

    let advance_success = session.advance_gate();
    assert!(
        advance_success.is_ok(),
        "Advancing with acknowledgment should succeed"
    );

    // Dynamic gate expansion: Gate 1 should be dynamically injected for the external dependent!
    assert_eq!(
        session.plan.gates.len(),
        2,
        "External dependent must be dynamically injected as Gate 1"
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.plan.gates[1].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));

    // 3. Rollback to Gate 0
    let restored = session
        .rollback_to_gate(0)
        .expect("Rollback should succeed");
    assert!(
        !restored.is_empty(),
        "Restored files list should not be empty"
    );
    let content_on_disk = fs::read_to_string(&tax_file).unwrap();
    assert_eq!(
        content_on_disk, original_tax_code,
        "Disk content must be restored on rollback"
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
}

fn two_gate_session(temp_dir: &std::path::Path) -> CorridorSession {
    let make_gate = |idx: usize, name: &str, status: GateStatus| CorridorGate {
        gate_index: idx,
        status,
        node: SemanticNode {
            symbol_id: format!("src/{}.ts#{}", name, name),
            display_name: name.to_string(),
            file_path: format!("src/{}.ts", name),
            byte_range: (0, 30),
            line_range: (1, 2),
            role: NodeRole::BusinessLogic,
            signature_hash: format!("h{}", idx),
            mutates_domain_state: false,
            is_exported: true,
        },
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    };
    let plan = CorridorPlan {
        corridor_id: "cor_test_order".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: None,
        gates: vec![
            make_gate(0, "gate0", GateStatus::Unlocked),
            make_gate(1, "gate1", GateStatus::Locked),
        ],
        pruned_nodes: Vec::new(),
    };
    CorridorSession::new(plan, temp_dir.to_path_buf())
}

#[test]
fn test_propose_gate_edit_out_of_order_rejected_before_any_write() {
    let guard = TempDirGuard::new("flowrail_state_out_of_order");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let gate1_path = temp_dir.join("src/gate1.ts");
    let original_gate1 = "export const gate1 = 'original';\n";
    fs::write(
        temp_dir.join("src/gate0.ts"),
        "export const gate0 = 'g0';\n",
    )
    .unwrap();
    fs::write(&gate1_path, original_gate1).unwrap();

    let mut session = two_gate_session(&temp_dir);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    let result = session.propose_gate_edit(
        1,
        "src/gate1.ts",
        "export const gate1 = 'mutated';\n",
        "h1_new",
        false,
    );
    let err = result.expect_err("Out-of-order edit must be rejected");
    assert!(
        err.to_string().contains("OUT_OF_ORDER_EDIT"),
        "Error must cite OUT_OF_ORDER_EDIT: {}",
        err
    );

    // Rejection must be side-effect free: bytes, checkpoints and phase unchanged
    assert_eq!(fs::read_to_string(&gate1_path).unwrap(), original_gate1);
    assert!(session.checkpoints.is_empty());
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // Positive control: the active gate still accepts edits afterwards
    session
        .propose_gate_edit(
            0,
            "src/gate0.ts",
            "export const gate0 = 'g0v2';\n",
            "h0_new",
            false,
        )
        .expect("Active gate edit should succeed");
}

#[test]
fn test_propose_gate_edit_invalid_index_rejected_without_side_effects() {
    let guard = TempDirGuard::new("flowrail_state_invalid_index");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    fs::write(
        temp_dir.join("src/gate0.ts"),
        "export const gate0 = 'g0';\n",
    )
    .unwrap();

    let mut session = two_gate_session(&temp_dir);

    // Out-of-bounds index whose path lives in a not-yet-existing directory
    let result = session.propose_gate_edit(
        99,
        "src/newdir/file.ts",
        "export const x = 1;\n",
        "hx",
        false,
    );
    assert!(result.is_err(), "Invalid gate index must be rejected");
    assert!(
        !temp_dir.join("src/newdir").exists(),
        "Rejected edit must not create directories"
    );
    assert!(session.checkpoints.is_empty());
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
}

fn new_file_session(temp_dir: PathBuf) -> CorridorSession {
    let node = SemanticNode {
        symbol_id: "src/created.ts#Created".to_string(),
        display_name: "Created".to_string(),
        file_path: "src/created.ts".to_string(),
        byte_range: (0, 10),
        line_range: (1, 1),
        role: NodeRole::BusinessLogic,
        signature_hash: "hash_new".to_string(),
        mutates_domain_state: false,
        is_exported: true,
    };
    let gate = CorridorGate {
        gate_index: 0,
        status: GateStatus::Unlocked,
        node,
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    };
    let plan = CorridorPlan {
        corridor_id: "cor_test_new_file".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: Some("src/created.ts#Created".to_string()),
        gates: vec![gate],
        pruned_nodes: Vec::new(),
    };
    CorridorSession::new(plan, temp_dir)
}

fn rollback_test_gate(idx: usize, file: &str, symbol: &str, status: GateStatus) -> CorridorGate {
    CorridorGate {
        gate_index: idx,
        status,
        node: SemanticNode {
            symbol_id: format!("{}#{}", file, symbol),
            display_name: symbol.to_string(),
            file_path: file.to_string(),
            byte_range: (0, 30),
            line_range: (1, 2),
            role: NodeRole::BusinessLogic,
            signature_hash: format!("h{}", idx),
            mutates_domain_state: false,
            is_exported: true,
        },
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    }
}

fn three_gate_session(temp_dir: &std::path::Path) -> CorridorSession {
    let plan = CorridorPlan {
        corridor_id: "cor_rollback_49".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: None,
        gates: vec![
            rollback_test_gate(0, "src/a.ts", "a", GateStatus::Unlocked),
            rollback_test_gate(1, "src/b.ts", "b", GateStatus::Locked),
            rollback_test_gate(2, "src/c.ts", "c", GateStatus::Locked),
        ],
        pruned_nodes: Vec::new(),
    };
    CorridorSession::new(plan, temp_dir.to_path_buf())
}

#[test]
fn test_rollback_forward_target_rejected_without_state_change() {
    let guard = TempDirGuard::new("flowrail_state_forward_rollback");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let original_a = "export const a = 'original';\n";
    fs::write(temp_dir.join("src/a.ts"), original_a).unwrap();
    fs::write(temp_dir.join("src/b.ts"), "export const b = 'original';\n").unwrap();
    fs::write(temp_dir.join("src/c.ts"), "export const c = 'original';\n").unwrap();

    let mut session = three_gate_session(&temp_dir);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // Forward rollback from gate 0 to gate 2 must be rejected: gates 0 and 1
    // were never proposed or verified, so rollback must not mark them Verified.
    let result = session.rollback_to_gate(2);
    assert!(result.is_err(), "Forward rollback target must be rejected");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("FORWARD_ROLLBACK"),
        "Error must cite FORWARD_ROLLBACK: {}",
        err_msg
    );

    // No state may change on a rejected forward rollback.
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.plan.gates[1].status, GateStatus::Locked);
    assert_eq!(session.plan.gates[2].status, GateStatus::Locked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
    assert!(session.checkpoints.is_empty());
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/a.ts")).unwrap(),
        original_a
    );

    // One step forward is still forward.
    assert!(session.rollback_to_gate(1).is_err());
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // Out-of-bounds targets stay rejected.
    assert!(session.rollback_to_gate(3).is_err());
}

#[test]
fn test_rollback_current_and_backward_targets_restore_checkpoints() {
    let guard = TempDirGuard::new("flowrail_state_backward_rollback");
    let temp_dir = guard.path().to_path_buf();
    fs::create_dir_all(temp_dir.join("src")).unwrap();
    let original_a = "export const a = 'original';\n";
    let original_b = "export const b = 'original';\n";
    fs::write(temp_dir.join("src/a.ts"), original_a).unwrap();
    fs::write(temp_dir.join("src/b.ts"), original_b).unwrap();
    fs::write(temp_dir.join("src/c.ts"), "export const c = 'original';\n").unwrap();

    let mut session = three_gate_session(&temp_dir);

    // Legitimately reach gate 1: propose + advance gate 0 (hash unchanged, no contagion).
    session
        .propose_gate_edit(0, "src/a.ts", "export const a = 'edited';\n", "h0", false)
        .expect("Propose edit at gate 0 should succeed");
    session
        .advance_gate()
        .expect("Advance gate 0 should succeed");
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);

    // Even with gate 0 verified, gate 2 is beyond the reached frontier.
    assert!(session.rollback_to_gate(2).is_err());
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.plan.gates[1].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));

    // Current target: propose at gate 1, then roll back to gate 1 to retry it.
    session
        .propose_gate_edit(1, "src/b.ts", "export const b = 'edited';\n", "h1", false)
        .expect("Propose edit at gate 1 should succeed");
    let restored = session
        .rollback_to_gate(1)
        .expect("Rollback to the current gate should succeed");
    assert_eq!(restored.len(), 1);
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/b.ts")).unwrap(),
        original_b
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);
    assert_eq!(session.plan.gates[1].status, GateStatus::Unlocked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(1));
    assert!(session.checkpoints.contains_key(&0));
    assert!(!session.checkpoints.contains_key(&1));

    // Backward target: roll back to gate 0, restoring its checkpointed file.
    let restored = session
        .rollback_to_gate(0)
        .expect("Backward rollback should succeed");
    assert_eq!(restored.len(), 1);
    assert_eq!(
        fs::read_to_string(temp_dir.join("src/a.ts")).unwrap(),
        original_a
    );
    assert_eq!(session.plan.gates[0].status, GateStatus::Unlocked);
    assert_eq!(session.plan.gates[1].status, GateStatus::Locked);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
}

#[test]
fn test_rollback_retains_checkpoint_when_new_file_removal_fails() {
    let guard = TempDirGuard::new("flowrail_state_rollback_fail");
    let temp_dir = guard.path().to_path_buf();
    let mut session = new_file_session(temp_dir.clone());

    // Edit creates a brand-new file; its checkpoint records it did not exist originally.
    let created_file = temp_dir.join("src/created.ts");
    session
        .propose_gate_edit(
            0,
            "src/created.ts",
            "export const created = 1;\n",
            "hash_post",
            false,
        )
        .expect("Propose edit should succeed");
    assert!(created_file.is_file());
    assert!(session.checkpoints.contains_key(&0));

    // Replace the created file with a directory so removal during rollback must fail.
    fs::remove_file(&created_file).unwrap();
    fs::create_dir_all(&created_file).unwrap();

    let result = session.rollback_to_gate(0);
    assert!(
        result.is_err(),
        "Rollback must surface the failed removal instead of reporting restoration"
    );
    assert!(
        session.checkpoints.contains_key(&0),
        "Failed rollback must retain the checkpoint so it can be retried"
    );
    assert!(
        created_file.is_dir(),
        "Directory at the file path must be left untouched"
    );

    // Clear the obstruction; the retained checkpoint must make retry succeed.
    fs::remove_dir_all(&created_file).unwrap();
    fs::write(&created_file, "export const created = 1;\n").unwrap();
    let restored = session
        .rollback_to_gate(0)
        .expect("Retry rollback should succeed");
    assert_eq!(restored.len(), 1);
    assert!(!created_file.exists(), "Retry must remove the created file");
    assert!(!session.checkpoints.contains_key(&0));
}

#[test]
fn test_rollback_new_file_already_absent_is_idempotent() {
    let guard = TempDirGuard::new("flowrail_state_rollback_absent");
    let temp_dir = guard.path().to_path_buf();
    let mut session = new_file_session(temp_dir.clone());

    let created_file = temp_dir.join("src/created.ts");
    session
        .propose_gate_edit(
            0,
            "src/created.ts",
            "export const created = 1;\n",
            "hash_post",
            false,
        )
        .expect("Propose edit should succeed");

    // The created file is already gone before rollback: removal is a no-op success.
    fs::remove_file(&created_file).unwrap();
    let restored = session
        .rollback_to_gate(0)
        .expect("Rollback of an already-absent file should succeed");
    assert_eq!(restored.len(), 1);
    assert!(!session.checkpoints.contains_key(&0));
}

fn make_gate(gate_index: usize, status: GateStatus, file_path: &str) -> CorridorGate {
    CorridorGate {
        gate_index,
        status,
        node: SemanticNode {
            symbol_id: format!("{}#Sym{}", file_path, gate_index),
            display_name: format!("Sym{}", gate_index),
            file_path: file_path.to_string(),
            byte_range: (0, 10),
            line_range: (1, 2),
            role: NodeRole::BusinessLogic,
            signature_hash: "hash_orig".to_string(),
            mutates_domain_state: false,
            is_exported: true,
        },
        upstream_contracts: Vec::new(),
        downstream_in_corridor: Vec::new(),
        blast_radius: BlastRadiusReport::safe_internal(),
    }
}

#[test]
fn test_blocked_gate_status_resets_on_corrected_proposal() {
    let guard = TempDirGuard::new("flowrail_state_blocked_test");
    let temp_dir = guard.path().to_path_buf();

    let plan = CorridorPlan {
        corridor_id: "cor_test_blocked".to_string(),
        intent: SliceIntent::MutateContract,
        entry_gate_symbol: "entry".to_string(),
        target_mutation_symbol: None,
        gates: vec![
            make_gate(0, GateStatus::Unlocked, "src/a.ts"),
            make_gate(1, GateStatus::Locked, "src/b.ts"),
        ],
        pruned_nodes: Vec::new(),
    };

    let mut session = CorridorSession::new(plan, temp_dir);
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));

    // 1. Syntax-invalid proposal blocks the gate
    session
        .record_proposed_edit(
            0,
            "original".to_string(),
            true,
            "broken (".to_string(),
            "hash_orig".to_string(),
            "hash_orig".to_string(),
            vec!["TS1005: ')' expected.".to_string()],
            false,
        )
        .expect("Recording a failing proposal should succeed");
    assert_eq!(session.plan.gates[0].status, GateStatus::Blocked);
    assert!(matches!(
        session.phase,
        SessionPhase::BlockedAtGate { gate_index: 0, .. }
    ));
    assert!(
        session.advance_gate().is_err(),
        "A blocked gate must not advance"
    );

    // 2. Corrected proposal on the same gate clears Blocked without advancing first
    session
        .record_proposed_edit(
            0,
            "original".to_string(),
            true,
            "fixed();".to_string(),
            "hash_orig".to_string(),
            "hash_orig".to_string(),
            Vec::new(),
            false,
        )
        .expect("Recording a corrected proposal should succeed");
    assert_eq!(
        session.plan.gates[0].status,
        GateStatus::Unlocked,
        "Successful correction must clear the Blocked status"
    );
    assert_eq!(session.phase, SessionPhase::ActiveGate(0));
    assert_eq!(
        session.plan.gates[1].status,
        GateStatus::Locked,
        "Unrelated gates must stay untouched"
    );

    // 3. The corrected gate can now advance
    let phase = session.advance_gate().expect("Corrected gate must advance");
    assert_eq!(phase, SessionPhase::ActiveGate(1));
    assert_eq!(session.plan.gates[0].status, GateStatus::Verified);

    // 4. A failing proposal on the new active gate blocks it again
    session
        .record_proposed_edit(
            1,
            "original".to_string(),
            true,
            "broken (".to_string(),
            "hash_orig".to_string(),
            "hash_orig".to_string(),
            vec!["TS1005: ')' expected.".to_string()],
            false,
        )
        .expect("Recording a failing proposal should succeed");
    assert_eq!(session.plan.gates[1].status, GateStatus::Blocked);
    assert!(session.advance_gate().is_err());
}
