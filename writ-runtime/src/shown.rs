//! What `choice` tells the host about a value: names and plain values, so that the host needs
//! neither the heap nor the tables of a module (spec 1.14.4, 2.14.2).

use writ_module::heap::read_string;

use crate::full_type::FullType;
use crate::gc::GcHeap;
use crate::heap::HeapObject;
use crate::host::HostError;
use crate::loader::LoadedModule;
use crate::type_specs::NominalSpace;
use crate::value::{EntityId, HeapRef, Value};

/// A struct or a class.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// With its namespace, but without type arguments.
    pub type_name: String,
    /// The names of the type arguments, such as `npc::Wolf[]`, for a type that has any.
    /// `None` if the object was made by code for which they were type parameters itself.
    pub type_args: Option<Vec<String>>,
    pub fields: Vec<(String, ShownValue)>,
}

#[derive(Debug, Clone)]
pub enum ShownValue {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Entity(EntityId),
    /// A struct or a class.
    Object(Shown),
    /// The value of an enum. The variants count from 0 in the order of their declaration.
    Variant {
        type_name: String,
        variant: u16,
        /// The name of the variant.
        name: String,
        values: Vec<ShownValue>,
    },
    Array(Vec<ShownValue>),
    /// What only the script can use, such as a function, an object in itself, and what is
    /// nested more than 128 deep.
    Opaque,
}

/// The same bits are the same number, as for `Value`.
impl PartialEq for ShownValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) | (Self::Opaque, Self::Opaque) => true,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Entity(a), Self::Entity(b)) => a == b,
            (Self::Object(a), Self::Object(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a == b,
            (
                Self::Variant {
                    type_name: a,
                    variant: va,
                    name: na,
                    values: a_values,
                },
                Self::Variant {
                    type_name: b,
                    variant: vb,
                    name: nb,
                    values: b_values,
                },
            ) => a == b && va == vb && na == nb && a_values == b_values,
            _ => false,
        }
    }
}

impl Shown {
    /// An error if this is not the basic choice, for a host that knows no other kind.
    pub fn must_be_basic(&self) -> Result<(), HostError> {
        match self.type_name.as_str() {
            "writ::Choice" => Ok(()),
            other => Err(HostError::NotSupported(format!(
                "the host does not know the kind of choice `{other}`"
            ))),
        }
    }

    pub fn field(&self, name: &str) -> Option<&ShownValue> {
        let mut fields = self.fields.iter();
        Some(&fields.find(|(field, _)| field == name)?.1)
    }

    /// The localization key and the default text of a field that is a `Text`.
    pub fn text(&self, name: &str) -> Option<(&str, &str)> {
        let ShownValue::Object(text) = self.field(name)? else {
            return None;
        };
        match (text.field("key")?, text.field("text")?) {
            (ShownValue::String(key), ShownValue::String(words)) => Some((key, words)),
            _ => None,
        }
    }
}

/// How deep a value is shown. What lies deeper is opaque: a host does not draw it, and a
/// list of many thousand nested values would overflow the stack.
pub(crate) const SHOWN_DEPTH: usize = 128;

/// Reads the value that a script gives to `choice`.
pub(crate) struct Reader<'a> {
    pub heap: &'a dyn GcHeap,
    pub modules: &'a [LoadedModule],
    /// The objects around the one that is read, so that it ends with an object in itself.
    around: Vec<HeapRef>,
}

impl<'a> Reader<'a> {
    pub fn new(heap: &'a dyn GcHeap, modules: &'a [LoadedModule]) -> Self {
        Self {
            heap,
            modules,
            around: Vec::new(),
        }
    }

    /// The kind of a choice without `options`, and each option without `body`.
    pub fn choice(&mut self, value: Value) -> Result<(Shown, Vec<Shown>), String> {
        let (kind, options) = self.without(value, "options")?;
        let at = |name: &str| format!("choice: `{}` has no field `{name}`", kind.type_name);
        let Some(Value::Ref(options)) = options else {
            return Err(at("options"));
        };
        let Ok(HeapObject::Array { elements, .. }) = self.heap.get_object(options) else {
            return Err(at("options"));
        };
        let mut shown = Vec::with_capacity(elements.len());
        for option in elements {
            let (option, body) = self.without(*option, "body")?;
            let name = &option.type_name;
            if option.text("label").is_none() || body.is_none() {
                return Err(format!(
                    "choice: an option of the type `{name}` needs the fields `label: Text` and `body`"
                ));
            }
            shown.push(option);
        }
        Ok((kind, shown))
    }

    /// A struct or a class without one of its fields, and the value of this field.
    fn without(&mut self, value: Value, field: &str) -> Result<(Shown, Option<Value>), String> {
        let object = match value {
            Value::Ref(object) | Value::Struct { href: object, .. } => object,
            _ => return Err("choice: this is no choice".into()),
        };
        let Ok(HeapObject::Struct {
            type_key,
            type_spec,
            fields,
        }) = self.heap.get_object(object)
        else {
            return Err("choice: this is no choice".into());
        };
        let names = self.field_names(*type_key);
        let left_out = names.iter().position(|name| name == field);
        let given = left_out.and_then(|at| fields.get(at)).copied();
        self.around.push(object);
        let fields = names.into_iter().zip(fields);
        let fields = fields.filter(|(name, _)| name != field);
        let fields = fields.map(|(name, value)| (name, self.value(*value)));
        let fields = fields.collect();
        self.around.pop();
        let shown = Shown {
            type_name: self.type_name(*type_key),
            type_args: self.type_args(*type_spec),
            fields,
        };
        Ok((shown, given))
    }

    fn value(&mut self, value: Value) -> ShownValue {
        let object = match value {
            Value::Void => return ShownValue::Null,
            Value::Int(number) => return ShownValue::Int(number),
            Value::Float(number) => return ShownValue::Float(number),
            Value::Bool(truth) => return ShownValue::Bool(truth),
            Value::Entity(entity) => return ShownValue::Entity(entity),
            Value::Component { .. } => return ShownValue::Opaque,
            Value::Ref(object) | Value::Struct { href: object, .. } => object,
        };
        if self.around.len() == SHOWN_DEPTH || self.around.contains(&object) {
            return ShownValue::Opaque;
        }
        self.around.push(object);
        let shown = match self.heap.get_object(object) {
            Ok(HeapObject::String(text)) => ShownValue::String(text.clone()),
            Ok(HeapObject::Struct {
                type_key,
                type_spec,
                fields,
            }) => {
                let names = self.field_names(*type_key).into_iter();
                let fields = names.zip(fields);
                let fields = fields.map(|(name, value)| (name, self.value(*value)));
                ShownValue::Object(Shown {
                    fields: fields.collect(),
                    type_name: self.type_name(*type_key),
                    type_args: self.type_args(*type_spec),
                })
            }
            Ok(HeapObject::Array { elements, .. }) => ShownValue::Array(self.all(elements)),
            Ok(HeapObject::Enum {
                type_idx,
                tag,
                fields,
            }) => match (self.type_name(*type_idx).as_str(), &fields[..]) {
                // `null` is no object, so this is the value that is there.
                ("writ::Option", [some]) => self.value(*some),
                (type_name, values) => ShownValue::Variant {
                    type_name: type_name.to_string(),
                    variant: *tag,
                    name: self.variant_name(*type_idx, *tag),
                    values: self.all(values),
                },
            },
            Ok(HeapObject::Boxed(inner)) => self.value(*inner),
            Ok(HeapObject::Delegate { .. }) | Err(_) => ShownValue::Opaque,
        };
        self.around.pop();
        shown
    }

    fn all(&mut self, values: &[Value]) -> Vec<ShownValue> {
        values.iter().map(|value| self.value(*value)).collect()
    }

    fn type_name(&self, type_key: u32) -> String {
        let (module, row) = ((type_key >> 16) as usize, (type_key & 0xFFFF) as usize);
        type_name(self.modules, module, row).unwrap_or_else(|| "?".into())
    }

    fn variant_name(&self, type_key: u32, tag: u16) -> String {
        let (module, row) = ((type_key >> 16) as usize, (type_key & 0xFFFF) as usize);
        let name = self.modules.get(module).and_then(|module| {
            let variants = module.module.type_variants(row);
            let (variant, _) = variants.get(usize::from(tag))?;
            read_string(&module.module.string_heap, variant.name).ok()
        });
        name.unwrap_or("?").to_string()
    }

    /// The names of the type arguments with which an object was made.
    fn type_args(&self, type_spec: Option<(usize, u32)>) -> Option<Vec<String>> {
        let Some((module, token)) = type_spec else {
            return Some(Vec::new());
        };
        let token = writ_module::MetadataToken(token);
        let full = FullType::of_token(token, module, NominalSpace::Type, self.modules)?;
        let FullType::Named { args, .. } = full else {
            return None;
        };
        let names = args.iter().map(|arg| match arg.is_open() {
            true => None,
            false => crate::type_names::type_name(arg, self.modules),
        });
        names.collect()
    }

    fn field_names(&self, type_key: u32) -> Vec<String> {
        let (module, row) = ((type_key >> 16) as usize, (type_key & 0xFFFF) as usize);
        let Some(module) = self.modules.get(module).map(|module| &module.module) else {
            return Vec::new();
        };
        if row >= module.type_defs.len() {
            return Vec::new();
        }
        let fields = module.field_defs[module.type_field_range(row)].iter();
        let names = fields.map(|field| read_string(&module.string_heap, field.name));
        names.map(|name| name.unwrap_or("?").to_string()).collect()
    }
}

/// The name of a type with its namespace.
pub(crate) fn type_name(modules: &[LoadedModule], module: usize, row: usize) -> Option<String> {
    let module = &modules.get(module)?.module;
    let type_def = module.type_defs.get(row)?;
    let read = |offset| read_string(&module.string_heap, offset).ok();
    let (namespace, name) = (read(type_def.namespace)?, read(type_def.name)?);
    Some(match namespace {
        "" => name.to_string(),
        namespace => format!("{namespace}::{name}"),
    })
}
