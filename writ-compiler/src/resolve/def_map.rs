//! DefMap: the central symbol table for name resolution.
//!
//! All top-level declarations are collected into the DefMap during Pass 1.
//! Each definition gets a unique `DefId` from an arena allocator.

use std::sync::{Mutex, MutexGuard, PoisonError};

use chumsky::span::SimpleSpan;
use id_arena::Arena;
use rustc_hash::{FxHashMap, FxHashSet};
use writ_diagnostics::{Diagnostic, FileId};

use crate::resolve::error::ResolutionError;
use crate::resolve::prelude::{CHOICE_TYPE_NAMES, is_prelude_name};

/// A unique identifier for a definition, allocated from an arena.
pub type DefId = id_arena::Id<DefEntry>;

/// The central symbol table for all top-level declarations.
#[derive(Debug)]
pub struct DefMap {
    /// Arena storing all definition entries.
    pub arena: Arena<DefEntry>,
    /// Public definitions indexed by fully-qualified name (e.g., "survival::Potion").
    /// For overloaded functions, stores the *first* overload; use `fn_overloads` for the full set.
    pub by_fqn: FxHashMap<String, DefId>,
    /// Per-file private definitions indexed by fully-qualified name.
    pub file_private: FxHashMap<FileId, FxHashMap<String, DefId>>,
    /// Namespace to list of public member DefIds.
    pub namespace_members: FxHashMap<String, Vec<DefId>>,
    /// All impl block DefIds (for later association in Pass 2).
    pub impl_blocks: Vec<DefId>,
    /// Function overload sets indexed by FQN. Present only when a name has 2+ overloads.
    pub fn_overloads: FxHashMap<String, Vec<DefId>>,
    /// Functions originating from `dlg` declarations, including injected
    /// dependency methods carrying the dialogue metadata flag.
    pub dialogue_defs: FxHashSet<DefId>,
    /// The names of the variants of the enums of libraries.
    pub library_variants: FxHashMap<DefId, Vec<String>>,
    /// What the `using` declarations of all files bring into scope.
    pub imports: Vec<Import>,
    /// The imports that `look_up` needed for a name.
    used_imports: Mutex<FxHashSet<usize>>,
}

/// A `using` declaration, or one variant of a `using Enum::*`.
#[derive(Debug, Clone)]
pub struct Import {
    pub file: FileId,
    /// The namespace whose code can use it, with everything nested in it.
    pub namespace: String,
    /// The new name. Without one, all public names of the target are in scope.
    pub alias: Option<String>,
    /// The full name of a definition, a namespace or a variant.
    pub target: String,
    pub is_variant: bool,
    pub span: SimpleSpan,
}

impl Import {
    /// The full name that a name in the source stands for through this declaration.
    fn full_name(&self, name: &str) -> Option<String> {
        let Some(alias) = &self.alias else {
            return Some(format!("{}::{name}", self.target));
        };
        let rest = name.strip_prefix(alias.as_str())?;
        (rest.is_empty() || rest.starts_with("::")).then(|| format!("{}{rest}", self.target))
    }
}

/// A place in the source. Its file and namespace decide what a name means there.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub file: FileId,
    pub namespace: &'a str,
}

impl<'a> Place<'a> {
    /// The namespace of the place and those around it, from the inside out.
    fn namespaces(self) -> impl Iterator<Item = &'a str> {
        std::iter::successors(Some(self.namespace), |inner| {
            let outer = inner.rsplit_once("::").map_or("", |(outer, _)| outer);
            (!inner.is_empty()).then_some(outer)
        })
    }
}

/// What a name means at a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Nothing,
    /// The definition, and the import that it came through.
    One(DefId, Option<usize>),
    /// Imports that bring different definitions of this name.
    Several(Vec<DefId>),
}

/// The full name of a definition in a namespace.
pub fn full_name(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_string()
    } else {
        format!("{namespace}::{name}")
    }
}

impl DefMap {
    /// Create an empty DefMap.
    pub fn new() -> Self {
        Self {
            arena: Arena::new(),
            by_fqn: FxHashMap::default(),
            file_private: FxHashMap::default(),
            namespace_members: FxHashMap::default(),
            impl_blocks: Vec::new(),
            fn_overloads: FxHashMap::default(),
            dialogue_defs: FxHashSet::default(),
            library_variants: FxHashMap::default(),
            imports: Vec::new(),
            used_imports: Mutex::default(),
        }
    }

    /// Insert a definition into the map.
    ///
    /// - For `Pub` visibility: inserts into `by_fqn` by FQN. If duplicate, emits E0001 diagnostic
    ///   (unless both are functions, in which case they form an overload set).
    /// - For `Private` visibility: inserts into `file_private` by FQN.
    /// - Impl blocks are also pushed onto `impl_blocks`.
    pub fn insert(
        &mut self,
        fqn: String,
        mut entry: DefEntry,
        diags: &mut Vec<Diagnostic>,
    ) -> DefId {
        let is_impl = matches!(entry.kind, DefKind::Impl);
        let is_fn = matches!(entry.kind, DefKind::Fn | DefKind::ExternFn);

        // Allocate arena slot
        let id = self.arena.alloc(entry.clone());

        // Update the entry's knowledge of its own id (stored externally; the arena copy is separate)
        entry.id = Some(id);

        // For impl blocks, always track them
        if is_impl {
            self.impl_blocks.push(id);
        }

        match entry.vis {
            DefVis::Pub => {
                if let Some(&existing_id) = self.by_fqn.get(&fqn) {
                    let existing = &self.arena[existing_id];
                    let existing_is_fn = matches!(existing.kind, DefKind::Fn | DefKind::ExternFn);

                    if is_fn && existing_is_fn {
                        // Function overloading: add to overload set
                        let overloads = self
                            .fn_overloads
                            .entry(fqn.clone())
                            .or_insert_with(|| vec![existing_id]);
                        overloads.push(id);
                        // Track namespace membership for the new overload
                        self.namespace_members
                            .entry(entry.namespace.clone())
                            .or_default()
                            .push(id);
                    } else {
                        diags.push(
                            ResolutionError::DuplicateDefinition {
                                name: fqn.clone(),
                                first_file: existing.file_id,
                                first_span: existing.name_span,
                                second_file: entry.file_id,
                                second_span: entry.name_span,
                            }
                            .into(),
                        );
                    }
                } else {
                    self.by_fqn.insert(fqn.clone(), id);
                    // Track namespace membership
                    self.namespace_members
                        .entry(entry.namespace.clone())
                        .or_default()
                        .push(id);
                }
            }
            DefVis::Private => {
                if is_fn {
                    // For private functions, also support overloading via fn_overloads.
                    // file_private stores one DefId per FQN; overloads go in fn_overloads.
                    let privates = self.file_private.entry(entry.file_id).or_default();
                    if let Some(&existing_id) = privates.get(&fqn) {
                        let existing = &self.arena[existing_id];
                        if matches!(existing.kind, DefKind::Fn | DefKind::ExternFn) {
                            // Private function overload
                            let key = format!("{fqn}@{}", entry.file_id.0);
                            let overloads = self
                                .fn_overloads
                                .entry(key)
                                .or_insert_with(|| vec![existing_id]);
                            overloads.push(id);
                        }
                    } else {
                        privates.insert(fqn, id);
                    }
                } else {
                    self.file_private
                        .entry(entry.file_id)
                        .or_default()
                        .insert(fqn, id);
                }
            }
        }

        id
    }

    /// Look up a public definition by fully-qualified name.
    pub fn get(&self, fqn: &str) -> Option<DefId> {
        self.by_fqn.get(fqn).copied()
    }

    /// The definition with this full name, if the file can use it.
    pub fn declared(&self, fqn: &str, file: FileId) -> Option<DefId> {
        let private = || self.file_private.get(&file)?.get(fqn).copied();
        self.get(fqn).or_else(private)
    }

    /// Look up a name, which can be a path, as the code at a place sees it.
    ///
    /// The namespace of the place comes first, then what is imported there, then the
    /// namespaces around it, and the prelude at last. A leading `::` starts at the root.
    pub fn look_up(&self, name: &str, place: Place<'_>) -> Found {
        if let Some(fqn) = name.strip_prefix("::") {
            let found = self.declared(fqn, place.file);
            return found.map_or(Found::Nothing, |def_id| Found::One(def_id, None));
        }
        for namespace in place.namespaces() {
            if let Some(def_id) = self.declared(&full_name(namespace, name), place.file) {
                return Found::One(def_id, None);
            }
            let mut found: Vec<(DefId, usize)> = Vec::new();
            for (at, import) in self.imports_of(place.file, namespace) {
                let fqn = import.full_name(name);
                let Some(def_id) = fqn.and_then(|fqn| self.declared(&fqn, place.file)) else {
                    continue;
                };
                if found.iter().all(|(other, _)| *other != def_id) {
                    found.push((def_id, at));
                }
            }
            match found[..] {
                [] => {}
                [(def_id, at)] => {
                    self.used().insert(at);
                    return Found::One(def_id, Some(at));
                }
                _ => return Found::Several(found.into_iter().map(|(def_id, _)| def_id).collect()),
            }
        }
        let is_known = is_prelude_name(name) || CHOICE_TYPE_NAMES.contains(&name);
        let prelude = is_known.then(|| self.get(&format!("writ::{name}")));
        prelude
            .flatten()
            .map_or(Found::Nothing, |def_id| Found::One(def_id, None))
    }

    /// Like `look_up`, for a name that was checked before: the first definition.
    pub fn find(&self, name: &str, place: Place<'_>) -> Option<DefId> {
        match self.look_up(name, place) {
            Found::Nothing => None,
            Found::One(def_id, _) => Some(def_id),
            Found::Several(found) => found.first().copied(),
        }
    }

    fn used(&self) -> MutexGuard<'_, FxHashSet<usize>> {
        let used = self.used_imports.lock();
        used.unwrap_or_else(PoisonError::into_inner)
    }

    /// A warning (W0001) for each `using` that no name needed. It is complete once the
    /// types are checked: only then all names have been looked up.
    pub fn unused_imports(&self) -> Vec<Diagnostic> {
        let used = self.used();
        let imports = self.imports.iter().enumerate();
        let unused = imports.filter(|(at, import)| !import.is_variant && !used.contains(at));
        unused
            .map(|(_, import)| {
                let last = import.target.rsplit("::").next();
                let alias = import.alias.as_deref().or(last).unwrap_or_default();
                ResolutionError::UnusedImport {
                    alias: alias.to_string(),
                    span: import.span,
                    file: import.file,
                }
                .into()
            })
            .collect()
    }

    /// The full name of the variant that `using Enum::*` gives this name.
    pub fn imported_variant(&self, name: &str, place: Place<'_>) -> Option<&str> {
        place.namespaces().find_map(|namespace| {
            let mut imports = self.imports_of(place.file, namespace);
            let found = imports
                .find(|(_, import)| import.is_variant && import.alias.as_deref() == Some(name));
            found.map(|(_, import)| import.target.as_str())
        })
    }

    fn imports_of(&self, file: FileId, namespace: &str) -> impl Iterator<Item = (usize, &Import)> {
        let imports = self.imports.iter().enumerate();
        imports.filter(move |(_, one)| one.file == file && one.namespace == namespace)
    }

    /// All functions that share the name of this one, with itself.
    pub fn overloads(&self, def_id: DefId) -> Vec<DefId> {
        let entry = self.get_entry(def_id);
        let mut key = entry.full_name();
        if entry.vis == DefVis::Private {
            key = format!("{key}@{}", entry.file_id.0);
        }
        let found = self.fn_overloads.get(&key).cloned();
        found.unwrap_or_else(|| vec![def_id])
    }

    /// Look up one public or private function overload by declaration identity.
    ///
    /// Spans are file-local offsets, so both the file and span must match.
    pub fn get_fn_by_span(
        &self,
        fqn: &str,
        file_id: FileId,
        name_span: SimpleSpan,
    ) -> Option<DefId> {
        if let Some(overloads) = self.fn_overloads.get(fqn) {
            for &id in overloads {
                if self.arena[id].file_id == file_id && self.arena[id].name_span == name_span {
                    return Some(id);
                }
            }
        }
        if let Some(&id) = self.by_fqn.get(fqn) {
            if self.arena[id].file_id == file_id && self.arena[id].name_span == name_span {
                return Some(id);
            }
        }
        self.get_private_fn_candidates(file_id, fqn)
            .into_iter()
            .find(|id| self.arena[*id].file_id == file_id && self.arena[*id].name_span == name_span)
    }

    /// Get the entry for a DefId.
    pub fn get_entry(&self, id: DefId) -> &DefEntry {
        &self.arena[id]
    }

    /// Get all function candidates for a given FQN (supports overloading).
    /// Returns a single-element slice for non-overloaded functions,
    /// or the full overload set if present.
    pub fn get_fn_candidates(&self, fqn: &str) -> Vec<DefId> {
        if let Some(overloads) = self.fn_overloads.get(fqn) {
            overloads.clone()
        } else if let Some(&id) = self.by_fqn.get(fqn) {
            vec![id]
        } else {
            vec![]
        }
    }

    /// Get all private function candidates for a given FQN in a file.
    pub fn get_private_fn_candidates(&self, file_id: FileId, name: &str) -> Vec<DefId> {
        let key = format!("{}@{}", name, file_id.0);
        if let Some(overloads) = self.fn_overloads.get(&key) {
            overloads.clone()
        } else if let Some(privates) = self.file_private.get(&file_id) {
            if let Some(&id) = privates.get(name) {
                vec![id]
            } else {
                vec![]
            }
        } else {
            vec![]
        }
    }

    /// Get all public members of a namespace.
    pub fn pub_members_of(&self, namespace: &str) -> &[DefId] {
        self.namespace_members
            .get(namespace)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
}

impl Default for DefMap {
    fn default() -> Self {
        Self::new()
    }
}

/// A definition entry in the DefMap.
#[derive(Debug, Clone)]
pub struct DefEntry {
    /// The arena-assigned ID (set after insertion).
    pub id: Option<DefId>,
    /// What kind of definition this is.
    pub kind: DefKind,
    /// Visibility: public or file-private.
    pub vis: DefVis,
    /// The file this definition appears in.
    pub file_id: FileId,
    /// The namespace this definition belongs to (e.g., "survival::combat").
    pub namespace: String,
    /// The simple name of the definition (e.g., "Potion").
    pub name: String,
    /// The span of just the name identifier.
    pub name_span: SimpleSpan,
    /// Generic type parameter names (e.g., ["T", "U"]).
    pub generics: Vec<String>,
    /// The span of the entire definition.
    pub span: SimpleSpan,
}

impl DefEntry {
    /// The fully-qualified name.
    pub fn full_name(&self) -> String {
        full_name(&self.namespace, &self.name)
    }

    /// The place of this definition, for the names inside it.
    pub fn place(&self) -> Place<'_> {
        Place {
            file: self.file_id,
            namespace: &self.namespace,
        }
    }
}

/// The kind of a top-level definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Fn,
    Struct,
    /// Class declaration (reference type, heap-allocated).
    Class,
    Entity,
    Enum,
    Contract,
    Impl,
    Component,
    ExternFn,
    ExternComponent,
    Const,
    Global,
    /// User-defined attribute declaration.
    AttributeDef,
}

/// Visibility of a definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefVis {
    /// Visible to all files (pub).
    Pub,
    /// Visible only within the defining file.
    Private,
}
