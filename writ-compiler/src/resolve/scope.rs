//! Scope chain for name resolution.
//!
//! The ScopeChain implements layered name lookup during Pass 2 resolution.
//! Lookup order: generics -> primitives -> prelude -> definitions (see `DefMap::look_up`).

use std::cell::RefCell;

use chumsky::span::SimpleSpan;
use rustc_hash::FxHashSet;
use writ_diagnostics::{Diagnostic, FileId};

use crate::resolve::def_map::{DefId, DefMap, Found, Place};
use crate::resolve::error::ResolutionError;
use crate::resolve::ir::PrimitiveTag;
use crate::resolve::prelude;

/// A scope layer in the scope chain.
#[derive(Debug, Clone)]
pub enum ScopeLayer {
    /// Generic type parameters (e.g., T, U from `fn foo<T, U>`).
    GenericParams(Vec<(String, SimpleSpan)>),
}

/// Result of a name lookup.
#[derive(Debug, Clone)]
pub enum LookupResult {
    /// Resolved to a DefId.
    Def(DefId),
    /// Resolved to a primitive type.
    Primitive(PrimitiveTag),
    /// Resolved to a generic type parameter.
    GenericParam(String),
    /// Resolved to a prelude type (Option, Result, etc.) -- represented by name since
    /// these don't have DefIds in the DefMap (they're built-in).
    PreludeType(String),
    /// Resolved to a prelude contract.
    PreludeContract(String),
    /// Not found.
    NotFound,
    /// Ambiguous (multiple candidates).
    Ambiguous(Vec<(DefId, String)>),
}

/// The scope chain for resolving names during Pass 2.
pub struct ScopeChain<'def> {
    /// Reference to the DefMap from Pass 1.
    pub def_map: &'def DefMap,
    /// The file being resolved.
    pub current_file: FileId,
    /// The current namespace (e.g., "survival::combat").
    pub current_ns: String,
    /// The imports of the `DefMap` that were used, for W0001.
    used_imports: RefCell<FxHashSet<usize>>,
    /// Stack of scope layers.
    pub layers: Vec<ScopeLayer>,
    /// Current self type (inside impl/entity method).
    pub self_type: Option<DefId>,
}

impl<'def> ScopeChain<'def> {
    /// Create a new scope chain for a file.
    pub fn new(def_map: &'def DefMap, current_file: FileId, current_ns: String) -> Self {
        Self {
            def_map,
            current_file,
            current_ns,
            used_imports: RefCell::default(),
            layers: Vec::new(),
            self_type: None,
        }
    }

    /// Push a generic params layer.
    pub fn push_generics(&mut self, params: Vec<(String, SimpleSpan)>) {
        self.layers.push(ScopeLayer::GenericParams(params));
    }

    /// Pop the top scope layer.
    pub fn pop_layer(&mut self) {
        self.layers.pop();
    }

    /// Resolve an unqualified type name.
    pub fn resolve_type(&self, name: &str) -> LookupResult {
        // 1. Check generic params (innermost first)
        for layer in self.layers.iter().rev() {
            let ScopeLayer::GenericParams(params) = layer;
            if params.iter().any(|(n, _)| n == name) {
                return LookupResult::GenericParam(name.to_string());
            }
        }

        // 2. Check primitives
        if let Some(tag) = primitive_tag(name) {
            return LookupResult::Primitive(tag);
        }

        // 3. Check prelude types
        if prelude::PRELUDE_TYPE_NAMES.contains(&name) {
            return LookupResult::PreludeType(name.to_string());
        }

        // 3b. Check prelude contracts
        if prelude::PRELUDE_CONTRACT_NAMES.contains(&name) {
            return LookupResult::PreludeContract(name.to_string());
        }

        // 4. Definitions: of the namespaces around, or imported
        match self.def_map.look_up(name, self.place()) {
            Found::Nothing => LookupResult::NotFound,
            Found::One(def_id, import) => {
                self.used_imports.borrow_mut().extend(import);
                LookupResult::Def(def_id)
            }
            Found::Several(found) => {
                let named = |def_id| (def_id, self.def_map.get_entry(def_id).full_name());
                LookupResult::Ambiguous(found.into_iter().map(named).collect())
            }
        }
    }

    fn place(&self) -> Place<'_> {
        Place {
            file: self.current_file,
            namespace: &self.current_ns,
        }
    }

    /// Collect all visible names in the current scope (for fuzzy suggestion).
    pub fn visible_names(&self) -> Vec<String> {
        let mut names = Vec::new();

        // Generic params
        for layer in &self.layers {
            let ScopeLayer::GenericParams(params) = layer;
            for (name, _) in params {
                names.push(name.clone());
            }
        }

        // Current namespace members
        if !self.current_ns.is_empty() {
            for def_id in self.def_map.pub_members_of(&self.current_ns) {
                let entry = self.def_map.get_entry(*def_id);
                names.push(entry.name.clone());
            }
        }

        // File-private names
        if let Some(privates) = self.def_map.file_private.get(&self.current_file) {
            for &def_id in privates.values() {
                names.push(self.def_map.get_entry(def_id).name.clone());
            }
        }

        // Root namespace names
        for fqn in self.def_map.by_fqn.keys() {
            if !fqn.contains("::") {
                names.push(fqn.clone());
            }
        }

        // Imports
        for import in &self.def_map.imports {
            if import.file != self.current_file {
                continue;
            }
            match &import.alias {
                Some(alias) => names.push(alias.clone()),
                None => {
                    let members = self.def_map.pub_members_of(&import.target);
                    names.extend(
                        members
                            .iter()
                            .map(|id| self.def_map.get_entry(*id).name.clone()),
                    );
                }
            }
        }

        names.sort();
        names.dedup();
        names
    }

    /// Emit W0001 warnings for unused imports.
    pub fn emit_unused_import_warnings(&self, diags: &mut Vec<Diagnostic>) {
        for (at, import) in self.def_map.imports.iter().enumerate() {
            let unused = !import.is_variant && !self.used_imports.borrow().contains(&at);
            if import.file == self.current_file && unused {
                let last = import.target.rsplit("::").next();
                let alias = import.alias.as_deref().or(last).unwrap_or_default();
                diags.push(
                    ResolutionError::UnusedImport {
                        alias: alias.to_string(),
                        span: import.span,
                        file: self.current_file,
                    }
                    .into(),
                );
            }
        }
    }
}

/// Map a type name to a PrimitiveTag.
fn primitive_tag(name: &str) -> Option<PrimitiveTag> {
    match name {
        "int" => Some(PrimitiveTag::Int),
        "float" => Some(PrimitiveTag::Float),
        "bool" => Some(PrimitiveTag::Bool),
        "string" => Some(PrimitiveTag::String),
        "void" => Some(PrimitiveTag::Void),
        _ => None,
    }
}
