use crate::error::{DecodeError, EncodeError};
use crate::heap;
// Intentional wildcard: tables module exports 24 row-struct types that form
// the domain vocabulary for module access and querying — all are used in this file.
use crate::tables::*;

/// Current binary module format version.
pub const FORMAT_VERSION: u16 = 11;

/// The 208-byte header of a binary module file.
#[derive(Debug, Clone)]
pub struct ModuleHeader {
    pub format_version: u16,
    pub flags: u16,
    pub module_name: u32,    // string heap offset
    pub module_version: u32, // string heap offset
    pub string_heap_offset: u32,
    pub string_heap_size: u32,
    pub blob_heap_offset: u32,
    pub blob_heap_size: u32,
    /// Table directory: 22 entries of (offset, row_count).
    pub table_directory: [(u32, u32); TableId::COUNT],
}

/// A decoded method body.
#[derive(Debug, Clone)]
pub struct MethodBody {
    /// Blob heap offsets for per-register TypeRef encodings.
    pub register_types: Vec<u32>,
    /// Raw instruction bytes (used for byte-exact round-trip).
    pub code: Vec<u8>,
    /// Debug local variable info (present only if debug flag is set).
    pub debug_locals: Vec<DebugLocal>,
    /// Source span mappings (present only if debug flag is set).
    pub source_spans: Vec<SourceSpan>,
}

/// Debug info: maps a register to a named local variable within a PC range.
#[derive(Debug, Clone, PartialEq)]
pub struct DebugLocal {
    pub register: u16,
    pub name: u32,     // string heap offset
    pub type_ref: u32, // blob heap offset (0 = unknown); added in format version 4
    pub start_pc: u32,
    pub end_pc: u32,
}

/// Debug info: maps a PC offset to a source location.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceSpan {
    pub pc: u32,
    pub line: u32,
    pub column: u16,
}

/// Complete in-memory representation of an IL module.
#[derive(Debug, Clone)]
pub struct Module {
    pub header: ModuleHeader,

    // Heaps
    pub string_heap: Vec<u8>,
    pub blob_heap: Vec<u8>,

    // All 22 metadata tables
    pub module_defs: Vec<ModuleDefRow>,
    pub module_refs: Vec<ModuleRefRow>,
    pub type_defs: Vec<TypeDefRow>,
    pub type_refs: Vec<TypeRefRow>,
    pub type_specs: Vec<TypeSpecRow>,
    pub field_defs: Vec<FieldDefRow>,
    pub field_refs: Vec<FieldRefRow>,
    pub method_defs: Vec<MethodDefRow>,
    pub method_refs: Vec<MethodRefRow>,
    pub param_defs: Vec<ParamDefRow>,
    pub contract_defs: Vec<ContractDefRow>,
    pub contract_methods: Vec<ContractMethodRow>,
    pub impl_defs: Vec<ImplDefRow>,
    pub generic_params: Vec<GenericParamRow>,
    pub generic_constraints: Vec<GenericConstraintRow>,
    pub global_defs: Vec<GlobalDefRow>,
    pub extern_defs: Vec<ExternDefRow>,
    pub component_slots: Vec<ComponentSlotRow>,
    pub locale_defs: Vec<LocaleDefRow>,
    pub export_defs: Vec<ExportDefRow>,
    pub attribute_defs: Vec<AttributeDefRow>,
    pub enum_variants: Vec<EnumVariantRow>,

    // Method bodies (one per MethodDef with body_size > 0)
    pub method_bodies: Vec<MethodBody>,
}

impl Module {
    /// Create a new empty module with initialized heaps and the current format version.
    pub fn new() -> Self {
        Module {
            header: ModuleHeader {
                format_version: FORMAT_VERSION,
                flags: 0,
                module_name: 0,
                module_version: 0,
                string_heap_offset: 0,
                string_heap_size: 0,
                blob_heap_offset: 0,
                blob_heap_size: 0,
                table_directory: [(0, 0); TableId::COUNT],
            },
            string_heap: heap::init_string_heap(),
            blob_heap: heap::init_blob_heap(),
            module_defs: Vec::new(),
            module_refs: Vec::new(),
            type_defs: Vec::new(),
            type_refs: Vec::new(),
            type_specs: Vec::new(),
            field_defs: Vec::new(),
            field_refs: Vec::new(),
            method_defs: Vec::new(),
            method_refs: Vec::new(),
            param_defs: Vec::new(),
            contract_defs: Vec::new(),
            contract_methods: Vec::new(),
            impl_defs: Vec::new(),
            generic_params: Vec::new(),
            generic_constraints: Vec::new(),
            global_defs: Vec::new(),
            extern_defs: Vec::new(),
            component_slots: Vec::new(),
            locale_defs: Vec::new(),
            export_defs: Vec::new(),
            attribute_defs: Vec::new(),
            enum_variants: Vec::new(),
            method_bodies: Vec::new(),
        }
    }

    /// Deserialize a module from spec-compliant bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Module, DecodeError> {
        crate::reader::from_bytes(bytes)
    }

    /// Serialize this module to spec-compliant bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, EncodeError> {
        crate::writer::to_bytes(self)
    }

    /// Return the indices of MethodDef rows explicitly owned by `owner`.
    ///
    /// Method ownership is authoritative in format version 6. The legacy
    /// `method_list` fields are intentionally not consulted here.
    pub fn method_indices_owned_by(&self, owner: crate::token::MetadataToken) -> Vec<usize> {
        self.method_defs
            .iter()
            .enumerate()
            .filter_map(|(idx, method)| (method.owner == owner).then_some(idx))
            .collect()
    }

    /// Return MethodDef indices owned directly by the 0-based TypeDef row.
    pub fn type_method_indices(&self, type_idx: usize) -> Vec<usize> {
        let owner = crate::token::MetadataToken::new(
            TableId::TypeDef.as_u8(),
            type_idx.saturating_add(1) as u32,
        );
        self.method_indices_owned_by(owner)
    }

    /// The methods that give the initial value of a field or global. A script cannot call
    /// them.
    pub fn initializer_methods(&self) -> Vec<crate::token::MetadataToken> {
        let mut methods: Vec<_> = self.field_defs.iter().map(|field| field.init).collect();
        methods.extend(self.global_defs.iter().map(|global| global.init));
        for slot in &self.component_slots {
            let values = crate::heap::read_blob(&self.blob_heap, slot.init).ok();
            let values = values.and_then(crate::tables::ComponentInit::decode);
            methods.extend(values.unwrap_or_default().iter().map(|value| value.method));
        }
        methods.retain(|method| !method.is_null());
        methods
    }

    /// Return the FieldDef indices of the 0-based TypeDef row.
    pub fn type_field_range(&self, type_idx: usize) -> std::ops::Range<usize> {
        // A list index of zero means that the type has no fields.
        let first = |row: &crate::tables::TypeDefRow| (row.field_list as usize).checked_sub(1);
        let end = self.field_defs.len();
        let Some(from) = self.type_defs.get(type_idx).and_then(first) else {
            return 0..0;
        };
        let to = self
            .type_defs
            .get(type_idx + 1)
            .and_then(first)
            .unwrap_or(end);
        from.min(end)..to.clamp(from.min(end), end)
    }

    /// The variants of the 0-based TypeDef row in the order of their tags, each with the
    /// FieldDef indices of its data.
    pub fn type_variants(&self, type_idx: usize) -> Vec<(&EnumVariantRow, std::ops::Range<usize>)> {
        let owner =
            crate::token::MetadataToken::new(TableId::TypeDef.as_u8(), (type_idx + 1) as u32);
        let mut from = self.type_field_range(type_idx).start;
        let own = self.enum_variants.iter().filter(|row| row.owner == owner);
        own.map(|row| {
            let fields = from..from + usize::from(row.field_count);
            from = fields.end;
            (row, fields)
        })
        .collect()
    }

    /// Return the MethodDef index of a lifecycle hook of the 0-based TypeDef row.
    pub fn type_hook_index(&self, type_idx: usize, kind: crate::HookKind) -> Option<usize> {
        let mut methods = self.type_method_indices(type_idx).into_iter();
        methods.find(|&index| crate::HookKind::from_flags(self.method_defs[index].flags) == kind)
    }

    /// Return MethodDef indices owned by the 0-based ImplDef row.
    pub fn impl_method_indices(&self, impl_idx: usize) -> Vec<usize> {
        let owner = crate::token::MetadataToken::new(
            TableId::ImplDef.as_u8(),
            impl_idx.saturating_add(1) as u32,
        );
        self.method_indices_owned_by(owner)
    }

    /// Return MethodDef indices for top-level functions.
    pub fn top_level_method_indices(&self) -> Vec<usize> {
        self.method_indices_owned_by(crate::token::MetadataToken::NULL)
    }
}

impl Default for Module {
    fn default() -> Self {
        Self::new()
    }
}
