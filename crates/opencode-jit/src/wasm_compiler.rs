//! Spec-compliant WebAssembly v1 binary compiler + WAT disassembly generator.
//!
//! Emits a standalone `.wasm` module importing host tool & guard functions, embedding step payloads
//! and expected invariants inside linear memory data segments, and compiling straight-line verified
//! execution opcodes (`exec_step` -> `check_invariant` -> branch `trigger_deopt`).

use crate::profiler::WorkflowStep;

/// Compiled binary `.wasm` module and human-readable WAT preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledWasmArtifact {
    pub wasm_bytes: Vec<u8>,
    pub wat_preview: String,
}

struct MemoryLayout {
    data: Vec<u8>,
    /// `(step_payload_ptr, step_payload_len, inv_ptr, inv_len, deopt_msg_ptr, deopt_msg_len)`
    step_ptrs: Vec<(u32, u32, u32, u32, u32, u32)>,
}

fn alloc_bytes(buf: &mut Vec<u8>, bytes: &[u8]) -> (u32, u32) {
    let ptr = buf.len() as u32;
    let len = bytes.len() as u32;
    buf.extend_from_slice(bytes);
    (ptr, len)
}

/// Compiles `steps` into a valid `.wasm` binary module + readable WAT preview.
pub fn compile_workflow_to_wasm(routine_id: &str, steps: &[WorkflowStep]) -> CompiledWasmArtifact {
    let mut data = Vec::new();
    let mut step_ptrs = Vec::with_capacity(steps.len());

    for (idx, step) in steps.iter().enumerate() {
        let payload = serde_json::json!({
            "step": idx,
            "name": step.name,
            "tool": step.tool,
            "template": step.template,
        })
        .to_string();
        let (sp, sl) = alloc_bytes(&mut data, payload.as_bytes());
        let (ip, il) = alloc_bytes(&mut data, step.invariant.operand.as_bytes());
        let reason = format!(
            "Invariant {:?}({}) failed at step {} ({})",
            step.invariant.kind, step.invariant.operand, idx, step.name
        );
        let (dp, dl) = alloc_bytes(&mut data, reason.as_bytes());
        step_ptrs.push((sp, sl, ip, il, dp, dl));
    }

    let layout = MemoryLayout { data, step_ptrs };
    let pages = ((layout.data.len().max(1) + 65535) / 65536).max(1) as u32;

    let mut wasm = Vec::new();
    // Magic + Version 1
    wasm.extend_from_slice(b"\0asm\x01\0\0\0");

    // Section 1: Types (3 signatures)
    // Type 0: (i32, i32, i32) -> i32   [exec_step, trigger_deopt]
    // Type 1: (i32, i32, i32, i32) -> i32 [check_invariant]
    // Type 2: () -> i32               [run_workflow]
    let mut types = Vec::new();
    push_uleb(&mut types, 3);
    types.extend_from_slice(&[0x60, 3, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    types.extend_from_slice(&[0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    types.extend_from_slice(&[0x60, 0, 1, 0x7F]);
    push_section(&mut wasm, 1, &types);

    // Section 2: Imports
    // 0: env.exec_step (type 0)
    // 1: env.check_invariant (type 1)
    // 2: env.trigger_deopt (type 0)
    let mut imports = Vec::new();
    push_uleb(&mut imports, 3);
    push_import_fn(&mut imports, "env", "exec_step", 0);
    push_import_fn(&mut imports, "env", "check_invariant", 1);
    push_import_fn(&mut imports, "env", "trigger_deopt", 0);
    push_section(&mut wasm, 2, &imports);

    // Section 3: Functions (1 local function: index 3, type 2)
    push_section(&mut wasm, 3, &[1, 2]);

    // Section 5: Memory (min = pages)
    let mut mem = Vec::new();
    push_uleb(&mut mem, 1);
    mem.push(0x00); // no max
    push_uleb(&mut mem, pages);
    push_section(&mut wasm, 5, &mem);

    // Section 7: Exports ("memory" mem 0, "run_workflow" func 3)
    let mut exports = Vec::new();
    push_uleb(&mut exports, 2);
    push_str(&mut exports, "memory");
    exports.push(0x02);
    push_uleb(&mut exports, 0);
    push_str(&mut exports, "run_workflow");
    exports.push(0x00);
    push_uleb(&mut exports, 3);
    push_section(&mut wasm, 7, &exports);

    // Section 10: Code (body of run_workflow)
    let mut body = Vec::new();
    body.push(0x00); // 0 locals
    for (idx, (step, &(sp, sl, ip, il, dp, dl))) in steps.iter().zip(&layout.step_ptrs).enumerate() {
        // Call exec_step(idx, sp, sl) -> discard or check
        push_i32_const(&mut body, idx as i32);
        push_i32_const(&mut body, sp as i32);
        push_i32_const(&mut body, sl as i32);
        body.push(0x10); // call 0 (exec_step)
        push_uleb(&mut body, 0);
        body.push(0x1A); // drop (exit code evaluated via check_invariant!)

        // Call check_invariant(idx, kind, ip, il) -> 1 if ok, 0 if failed
        push_i32_const(&mut body, idx as i32);
        push_i32_const(&mut body, step.invariant.kind as i32);
        push_i32_const(&mut body, ip as i32);
        push_i32_const(&mut body, il as i32);
        body.push(0x10); // call 1 (check_invariant)
        push_uleb(&mut body, 1);

        // if (ok == 0) { trigger_deopt(idx, dp, dl); drop; return -(idx + 1); }
        body.push(0x45); // i32.eqz
        body.extend_from_slice(&[0x04, 0x40]); // if void
        push_i32_const(&mut body, idx as i32);
        push_i32_const(&mut body, dp as i32);
        push_i32_const(&mut body, dl as i32);
        body.push(0x10); // call 2 (trigger_deopt)
        push_uleb(&mut body, 2);
        body.push(0x1A); // drop
        push_i32_const(&mut body, -((idx as i32) + 1));
        body.push(0x0F); // return
        body.push(0x0B); // end if
    }
    push_i32_const(&mut body, 0); // i32.const 0 (success)
    body.push(0x0B); // end func

    let mut code = Vec::new();
    push_uleb(&mut code, 1);
    push_uleb(&mut code, body.len() as u32);
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);

    // Section 11: Active Data segment at linear memory offset 0
    if !layout.data.is_empty() {
        let mut data_sec = Vec::new();
        push_uleb(&mut data_sec, 1);
        data_sec.push(0x00); // mem 0 active
        push_i32_const(&mut data_sec, 0);
        data_sec.push(0x0B); // end offset expr
        push_uleb(&mut data_sec, layout.data.len() as u32);
        data_sec.extend_from_slice(&layout.data);
        push_section(&mut wasm, 11, &data_sec);
    }

    let wat_preview = format_wat(routine_id, pages, steps, &layout);
    CompiledWasmArtifact { wasm_bytes: wasm, wat_preview }
}

fn format_wat(
    routine_id: &str,
    pages: u32,
    steps: &[WorkflowStep],
    layout: &MemoryLayout,
) -> String {
    let mut lines = vec![
        format!("(module ;; {routine_id} — compiled by OpenCode Trace-to-WASM JIT"),
        "  (import \"env\" \"exec_step\" (func $exec_step (param i32 i32 i32) (result i32)))".into(),
        "  (import \"env\" \"check_invariant\" (func $check_invariant (param i32 i32 i32 i32) (result i32)))".into(),
        "  (import \"env\" \"trigger_deopt\" (func $trigger_deopt (param i32 i32 i32) (result i32)))".into(),
        format!("  (memory (export \"memory\") {pages}) ;; {} bytes linear table", layout.data.len()),
        "  (func (export \"run_workflow\") (result i32)".into(),
    ];
    for (idx, (step, &(sp, sl, ip, il, dp, dl))) in steps.iter().zip(&layout.step_ptrs).enumerate() {
        lines.push(format!("    ;; Step {idx}: {} ({})", step.name, step.template));
        lines.push(format!("    (drop (call $exec_step (i32.const {idx}) (i32.const {sp}) (i32.const {sl})))"));
        lines.push(format!(
            "    (if (i32.eqz (call $check_invariant (i32.const {idx}) (i32.const {}) (i32.const {ip}) (i32.const {il})))",
            step.invariant.kind as i32
        ));
        lines.push(format!(
            "      (then (drop (call $trigger_deopt (i32.const {idx}) (i32.const {dp}) (i32.const {dl}))) (return (i32.const {})))",
            -((idx as i32) + 1)
        ));
        lines.push("    )".into());
    }
    lines.push("    (i32.const 0)".into());
    lines.push("  )".into());
    lines.push(")".into());
    lines.join("\n")
}

fn push_section(dst: &mut Vec<u8>, id: u8, payload: &[u8]) {
    dst.push(id);
    push_uleb(dst, payload.len() as u32);
    dst.extend_from_slice(payload);
}

fn push_import_fn(dst: &mut Vec<u8>, module: &str, name: &str, type_idx: u32) {
    push_str(dst, module);
    push_str(dst, name);
    dst.push(0x00); // func import
    push_uleb(dst, type_idx);
}

fn push_str(dst: &mut Vec<u8>, s: &str) {
    push_uleb(dst, s.len() as u32);
    dst.extend_from_slice(s.as_bytes());
}

fn push_uleb(dst: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        dst.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn push_sleb(dst: &mut Vec<u8>, mut val: i32) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        let sign_bit = (byte & 0x40) != 0;
        let done = (val == 0 && !sign_bit) || (val == -1 && sign_bit);
        dst.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn push_i32_const(dst: &mut Vec<u8>, val: i32) {
    dst.push(0x41);
    push_sleb(dst, val);
}
