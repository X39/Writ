//! Synthetic ExternDef injection for log-level and dialogue builtin functions.

use rustc_hash::FxHashSet;

use crate::resolve::def_map::{DefId, DefMap};

use crate::emit::module_builder::ModuleBuilder;
use writ_module::signature::{TypeSignature, encode_method_signature};

// =============================================================================
// Synthetic log-level ExternDef injection
// =============================================================================

/// Inject ExternDef rows for synthetic log-level builtin functions that are
/// actually referenced by the source code.
///
/// These have no AST entry (they are injected by inject_log_namespace in the resolver),
/// so we encode the sig blob directly: (string) -> void.
///
/// Encoding per spec §2.15.3:
///   u16 param_count (LE) + param TypeRef bytes + return TypeRef byte
///   string = 0x04, void = 0x00
///   Result: [0x01, 0x00, 0x04, 0x00]
///
/// Must be called AFTER all user-declared externs have been collected so that
/// existing extern token indices are not shifted.
pub fn inject_log_extern_defs(
    def_map: &DefMap,
    builder: &mut ModuleBuilder,
    called_ids: &FxHashSet<DefId>,
) {
    // Sig blob for (string) -> void: param_count=1 (u16 LE), string type tag, void return tag.
    let sig_bytes: Vec<u8> = vec![0x01, 0x00, 0x04, 0x00];
    let sig_blob = builder.blob_heap.intern(&sig_bytes);

    for &level in crate::resolve::prelude::LOG_NAMESPACE_LEVELS {
        let fqn = format!("log::{}", level);
        if let Some(def_id) = def_map.get(&fqn) {
            // Only emit the ExternDef row if the source actually calls this log function.
            if !called_ids.contains(&def_id) {
                continue;
            }
            builder.add_extern_def(
                &fqn, // name in ExternDef table (e.g. "log::info")
                sig_blob,
                &fqn, // import_name = same as name
                1,    // flags: pub
                Some(def_id),
            );
        }
    }
}

// =============================================================================
// Synthetic dialogue-builtin ExternDef injection
// =============================================================================

fn choice_signature(def_map: &DefMap, builder: &ModuleBuilder) -> Vec<u8> {
    let kind = def_map.get("writ::ChoiceKind");
    let kind = kind.and_then(|kind| builder.token_for_def(kind));
    let kind = kind.expect("writ-runtime has the contract ChoiceKind");
    let selected = TypeSignature::Generic {
        namespace: "writ".to_string(),
        name: "Option".to_string(),
        args: vec![TypeSignature::Int],
    };
    let kind = TypeSignature::Named(writ_module::MetadataToken(kind.0));
    encode_method_signature(&[kind], &selected).expect("the signature is short")
}

/// Inject ExternDef rows for synthetic dialogue builtin functions that are
/// actually referenced by the source code.
///
/// These have no AST entry (they are injected by inject_dialogue_namespace in the resolver).
/// Each builtin gets its own sig blob encoding.
///
/// Must be called AFTER all user-declared externs have been collected.
pub fn inject_dialogue_extern_defs(
    def_map: &DefMap,
    builder: &mut ModuleBuilder,
    called_ids: &FxHashSet<DefId>,
) {
    // Build sig blobs for each dialogue builtin.
    let sig_bytes = |name: &str, builder: &ModuleBuilder| match name {
        // say(speaker: Entity, text: string) -> void: 2 params, entity, string, void return
        "say" => vec![0x02, 0x00, 0x05, 0x04, 0x00],
        // say_localized(speaker: Entity, key: string, fallback: string) -> void: 3 params, entity, string, string, void return
        "say_localized" => vec![0x03, 0x00, 0x05, 0x04, 0x04, 0x00],
        // choice(kind: ChoiceKind) -> int?
        _ => choice_signature(def_map, builder),
    };

    for name in ["say", "say_localized", "choice"] {
        if let Some(def_id) = def_map.get(name) {
            if !called_ids.contains(&def_id) {
                continue;
            }
            let sig_bytes = sig_bytes(name, builder);
            let sig_blob = builder.blob_heap.intern(&sig_bytes);
            builder.add_extern_def(
                name,
                sig_blob,
                name,
                1, // flags: pub
                Some(def_id),
            );
        }
    }
}
