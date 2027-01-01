use crate::token::MetadataToken;

/// FieldDef flag: the field is visible outside its declaring scope.
pub const FIELD_FLAG_PUBLIC: u16 = 1 << 0;
/// FieldDef flag: the field has a declaration-time default value.
pub const FIELD_FLAG_HAS_DEFAULT: u16 = 1 << 1;
/// FieldDef flag: the field belongs to a component definition.
pub const FIELD_FLAG_COMPONENT: u16 = 1 << 2;
/// FieldDef flag: the field may be initialized during atomic construction, but
/// must not be changed afterward by `SET_FIELD` or reflection.
///
/// Source fields are read-only unless declared with the `mut` field modifier.
/// Runtime-provided and programmatically-authored modules use the same flag.
pub const FIELD_FLAG_READONLY: u16 = 1 << 3;

/// MethodDef flag: the method is visible outside its declaring scope.
pub const METHOD_FLAG_PUBLIC: u16 = 1 << 0;
/// MethodDef flag: the method has no implicit instance receiver.
pub const METHOD_FLAG_STATIC: u16 = 1 << 1;
/// MethodDef flag: the method is implemented by the runtime, not by IL bytecode.
pub const METHOD_FLAG_INTRINSIC: u16 = 1 << 7;
/// MethodDef flag: the top-level function originated from a dialogue declaration.
pub const METHOD_FLAG_DIALOGUE: u16 = 1 << 8;
/// MethodRef flag: the referenced method uses an implicit instance receiver.
pub const METHOD_REF_FLAG_HAS_RECEIVER: u16 = 1 << 0;

/// TypeDef kind discriminant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TypeDefKind {
    Struct = 0,
    Enum = 1,
    Entity = 2,
    Component = 3,
    Class = 4,
}

impl TypeDefKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Struct),
            1 => Some(Self::Enum),
            2 => Some(Self::Entity),
            3 => Some(Self::Component),
            4 => Some(Self::Class),
            _ => None,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

impl std::fmt::Display for TypeDefKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeDefKind::Struct => write!(f, "struct"),
            TypeDefKind::Enum => write!(f, "enum"),
            TypeDefKind::Entity => write!(f, "entity"),
            TypeDefKind::Component => write!(f, "component"),
            TypeDefKind::Class => write!(f, "class"),
        }
    }
}

/// The hook kind in bits 3-5 of `MethodDef.flags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HookKind {
    None = 0,
    Create = 1,
    Destroy = 2,
    Finalize = 3,
    Serialize = 4,
    Deserialize = 5,
    Interact = 6,
}

impl HookKind {
    /// The kind that the flags of a method name. A kind that does not exist is no hook.
    pub fn from_flags(flags: u16) -> Self {
        match (flags >> 3) & 0x07 {
            1 => Self::Create,
            2 => Self::Destroy,
            3 => Self::Finalize,
            4 => Self::Serialize,
            5 => Self::Deserialize,
            6 => Self::Interact,
            _ => Self::None,
        }
    }

    /// Parse a hook event name to a HookKind.
    pub fn from_event_name(name: &str) -> Self {
        match name {
            "create" => Self::Create,
            "destroy" => Self::Destroy,
            "finalize" => Self::Finalize,
            "serialize" => Self::Serialize,
            "deserialize" => Self::Deserialize,
            "interact" => Self::Interact,
            _ => Self::None,
        }
    }

    /// The name of the event, as after `on`.
    pub fn event_name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Create => "create",
            Self::Destroy => "destroy",
            Self::Finalize => "finalize",
            Self::Serialize => "serialize",
            Self::Deserialize => "deserialize",
            Self::Interact => "interact",
        }
    }
}

/// Table ID enum with explicit discriminants matching the spec table directory order (0-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TableId {
    ModuleDef = 0,
    ModuleRef = 1,
    TypeDef = 2,
    TypeRef = 3,
    TypeSpec = 4,
    FieldDef = 5,
    FieldRef = 6,
    MethodDef = 7,
    MethodRef = 8,
    ParamDef = 9,
    ContractDef = 10,
    ContractMethod = 11,
    ImplDef = 12,
    GenericParam = 13,
    GenericConstraint = 14,
    GlobalDef = 15,
    ExternDef = 16,
    ComponentSlot = 17,
    LocaleDef = 18,
    ExportDef = 19,
    AttributeDef = 20,
    EnumVariant = 21,
}

impl TableId {
    /// Number of metadata tables defined by the spec.
    pub const COUNT: usize = 22;

    pub fn from_u8(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::ModuleDef),
            1 => Some(Self::ModuleRef),
            2 => Some(Self::TypeDef),
            3 => Some(Self::TypeRef),
            4 => Some(Self::TypeSpec),
            5 => Some(Self::FieldDef),
            6 => Some(Self::FieldRef),
            7 => Some(Self::MethodDef),
            8 => Some(Self::MethodRef),
            9 => Some(Self::ParamDef),
            10 => Some(Self::ContractDef),
            11 => Some(Self::ContractMethod),
            12 => Some(Self::ImplDef),
            13 => Some(Self::GenericParam),
            14 => Some(Self::GenericConstraint),
            15 => Some(Self::GlobalDef),
            16 => Some(Self::ExternDef),
            17 => Some(Self::ComponentSlot),
            18 => Some(Self::LocaleDef),
            19 => Some(Self::ExportDef),
            20 => Some(Self::AttributeDef),
            21 => Some(Self::EnumVariant),
            _ => None,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

// ──── Table Row Structs ────────────────────────────────────────────────

/// Table 0: Module identity (always 1 row).
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleDefRow {
    pub name: u32,    // string heap offset
    pub version: u32, // string heap offset
    pub flags: u32,
}

/// Table 1: Dependencies on other modules.
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleRefRow {
    pub name: u32,        // string heap offset
    pub min_version: u32, // string heap offset
}

/// Table 2: Types defined in this module.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeDefRow {
    pub name: u32,      // string heap offset
    pub namespace: u32, // string heap offset
    pub kind: u8,       // TypeDefKind discriminant
    pub flags: u16,
    pub field_list: u32,  // next-index start in FieldDef (1-based; 0 is invalid)
    pub method_list: u32, // index of first MethodDef row (1-based)
}

/// Table 3: Types in other modules (resolved at load time).
#[derive(Debug, Clone, PartialEq)]
pub struct TypeRefRow {
    pub scope: MetadataToken, // ModuleRef token
    pub name: u32,            // string heap offset
    pub namespace: u32,       // string heap offset
}

/// Table 4: Instantiated generic types.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeSpecRow {
    pub signature: u32, // blob heap offset
}

/// Table 5: Fields on types defined here.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDefRow {
    pub name: u32,     // string heap offset
    pub type_sig: u32, // blob heap offset
    pub flags: u16,
    /// The method that returns the default value. Null for a field without a default.
    pub init: MetadataToken,
}

/// Table 6: Fields in other modules (resolved at load time).
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRefRow {
    pub parent: MetadataToken,
    pub name: u32,     // string heap offset
    pub type_sig: u32, // blob heap offset
}

/// Table 7: Methods/functions defined here.
#[derive(Debug, Clone, PartialEq)]
pub struct MethodDefRow {
    pub name: u32,      // string heap offset
    pub signature: u32, // blob heap offset
    pub flags: u16,
    pub body_offset: u32,
    pub body_size: u32,
    pub reg_count: u16,
    pub param_count: u16, // count of parameter registers r0..r(param_count-1)
    /// Explicit method owner. NULL denotes a top-level function; otherwise this
    /// is a TypeDef or ImplDef metadata token.
    pub owner: MetadataToken,
}

/// Table 8: Methods in other modules (resolved at load time).
#[derive(Debug, Clone, PartialEq)]
pub struct MethodRefRow {
    pub parent: MetadataToken,
    pub name: u32,      // string heap offset
    pub signature: u32, // blob heap offset
    pub flags: u16,
}

/// Table 9: Method parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamDefRow {
    pub name: u32,     // string heap offset
    pub type_sig: u32, // blob heap offset
    pub sequence: u16,
}

/// Table 10: Contract declarations.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractDefRow {
    pub name: u32,               // string heap offset
    pub namespace: u32,          // string heap offset
    pub method_list: u32,        // index of first ContractMethod row
    pub generic_param_list: u32, // index of first GenericParam row
}

/// Table 11: Method slots within a contract.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractMethodRow {
    pub name: u32,      // string heap offset
    pub signature: u32, // blob heap offset
    pub slot: u16,
}

/// Table 12: Contract implementations.
#[derive(Debug, Clone, PartialEq)]
pub struct ImplDefRow {
    pub type_token: MetadataToken,
    pub contract: MetadataToken,
    pub method_list: u32, // index of first MethodDef row for this impl
}

/// Table 13: Type parameters on types/methods.
#[derive(Debug, Clone, PartialEq)]
pub struct GenericParamRow {
    pub owner: MetadataToken,
    pub owner_kind: u8,
    pub ordinal: u16,
    pub name: u32, // string heap offset
}

/// Table 14: Bounds on type parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct GenericConstraintRow {
    pub param: u32, // GenericParam row index
    pub constraint: MetadataToken,
}

/// Table 15: Constants and `global mut` variables.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalDefRow {
    pub name: u32,     // string heap offset
    pub type_sig: u32, // blob heap offset
    pub flags: u16,
    /// The method that gives the start value.
    pub init: MetadataToken,
}

/// Table 16: Extern function/type declarations.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternDefRow {
    pub name: u32,        // string heap offset
    pub signature: u32,   // blob heap offset
    pub import_name: u32, // string heap offset
    pub flags: u16,
}

/// Table 17: Entity -> component bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentSlotRow {
    pub owner_entity: MetadataToken,
    pub component_type: MetadataToken,
    pub init: u32, // blob heap offset, see `ComponentInit`
}

/// The initial value of one field of a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentInit {
    /// FieldDef or FieldRef.
    pub field: MetadataToken,
    /// MethodDef or MethodRef, which returns the value.
    pub method: MetadataToken,
}

impl ComponentInit {
    pub fn encode(values: &[Self]) -> Vec<u8> {
        let mut blob = (values.len() as u16).to_le_bytes().to_vec();
        for value in values {
            blob.extend(value.field.0.to_le_bytes());
            blob.extend(value.method.0.to_le_bytes());
        }
        blob
    }

    /// None if the blob is damaged.
    pub fn decode(blob: &[u8]) -> Option<Vec<Self>> {
        let (count, values) = blob.split_first_chunk()?;
        let (values, rest) = values.as_chunks::<8>();
        let complete = rest.is_empty() && values.len() == usize::from(u16::from_le_bytes(*count));
        let token = |bytes: &[u8]| {
            let bytes = bytes.try_into().expect("a token has four bytes");
            MetadataToken(u32::from_le_bytes(bytes))
        };
        complete.then(|| {
            let values = values.iter().map(|value| Self {
                field: token(&value[..4]),
                method: token(&value[4..]),
            });
            values.collect()
        })
    }
}

/// Table 18: Dialogue locale dispatch.
#[derive(Debug, Clone, PartialEq)]
pub struct LocaleDefRow {
    pub dlg_method: MetadataToken,
    pub locale: u32, // string heap offset
    pub loc_method: MetadataToken,
}

/// Table 19: Convenience index of pub-visible items.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportDefRow {
    pub name: u32, // string heap offset
    pub item_kind: u8,
    pub item: MetadataToken,
}

/// owner_kind value for attribute *declarations* (vs. applications which use 0/1/2).
pub const ATTR_OWNER_KIND_DECL: u8 = 3;

/// Table 20: Metadata attributes.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeDefRow {
    pub owner: MetadataToken,
    pub owner_kind: u8,
    pub name: u32,  // string heap offset
    pub value: u32, // blob heap offset
}

/// The fields of the variant are declared in braces.
pub const VARIANT_FLAG_BRACES: u16 = 1;

/// Table 21: The variants of an enum, in the order of their tags.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariantRow {
    pub owner: MetadataToken,
    pub name: u32, // string heap offset
    pub field_count: u16,
    pub flags: u16,
}
