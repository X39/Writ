//! Diagnostic error and warning code constants.
//!
//! Error codes (E-series) indicate hard errors that prevent compilation.
//! Warning codes (W-series) indicate potential issues that do not block compilation.

// Error codes
pub const E0001: &str = "E0001"; // duplicate definition
pub const E0002: &str = "E0002"; // prelude shadow
pub const E0003: &str = "E0003"; // unresolved name
pub const E0004: &str = "E0004"; // ambiguous name
pub const E0005: &str = "E0005"; // visibility violation
pub const E0006: &str = "E0006"; // invalid attribute target
pub const E0007: &str = "E0007"; // invalid speaker
pub const E0008: &str = "E0008"; // builtin attribute shadow
pub const E0009: &str = "E0009"; // missing [Conditional] fallback
pub const E0010: &str = "E0010"; // ambiguous active conditions

// Type error codes (E01xx series)
pub const E0100: &str = "E0100"; // type mismatch
pub const E0101: &str = "E0101"; // arity mismatch
pub const E0102: &str = "E0102"; // undefined variable
pub const E0103: &str = "E0103"; // unsatisfied contract bound
pub const E0104: &str = "E0104"; // not callable
pub const E0105: &str = "E0105"; // cannot infer type
pub const E0106: &str = "E0106"; // unknown field
pub const E0107: &str = "E0107"; // mutation through an immutable place
pub const E0108: &str = "E0108"; // immutable binding reassignment
pub const E0109: &str = "E0109"; // missing return
pub const E0110: &str = "E0110"; // not a method receiver
pub const E0111: &str = "E0111"; // operator not implemented
pub const E0112: &str = "E0112"; // missing contract impl (for suggestions)
pub const E0113: &str = "E0113"; // ? on non-Option
pub const E0114: &str = "E0114"; // ? in wrong return context
pub const E0115: &str = "E0115"; // try on non-Result / wrong return context
pub const E0116: &str = "E0116"; // non-exhaustive match
pub const E0117: &str = "E0117"; // missing field in construction
pub const E0118: &str = "E0118"; // not iterable
pub const E0119: &str = "E0119"; // closure capture error
pub const E0120: &str = "E0120"; // None used without type annotation
pub const E0121: &str = "E0121"; // recursive struct has infinite size
pub const E0122: &str = "E0122"; // contract used as type annotation
pub const E0123: &str = "E0123"; // incomplete contract implementation
pub const E0124: &str = "E0124"; // ambiguous overloaded call
pub const E0125: &str = "E0125"; // ambiguous implementation specialization
pub const E0126: &str = "E0126"; // unsupported spawn target
pub const E0127: &str = "E0127"; // invalid dialogue transition target
pub const E0128: &str = "E0128"; // duplicate field initializer
pub const E0130: &str = "E0130"; // getOrCreate of a type with a field without a default
pub const E0131: &str = "E0131"; // findAll or getOrCreate without an entity type
pub const E0132: &str = "E0132"; // a jump out of the block of a defer
pub const E0133: &str = "E0133"; // a variable of the loop around a defer
pub const E0134: &str = "E0134"; // something else than a component type in `entity[...]`
pub const E0135: &str = "E0135"; // an entity made or found without its full type
pub const E0136: &str = "E0136"; // a constant whose value is not known while compiling
pub const E0137: &str = "E0137"; // a start value that reads a variable without a value
pub const E0138: &str = "E0138"; // a choice of a type that is no kind of choice
pub const E0139: &str = "E0139"; // a value for a field that the compiler fills in a choice
pub const E0140: &str = "E0140"; // a localization key for something else than a Text
pub const E0141: &str = "E0141"; // ^n or an open range without an array or a string
pub const E0142: &str = "E0142"; // a type with too few or too many type arguments
pub const E0143: &str = "E0143"; // a variant in another form than the declared one
pub const E0144: &str = "E0144"; // a pattern that binds a name twice or misses a field

// Warning codes
pub const W0001: &str = "W0001"; // unused import
pub const W0002: &str = "W0002"; // import shadow
pub const W0003: &str = "W0003"; // generic shadow
pub const W0004: &str = "W0004"; // namespace path mismatch
pub const W0005: &str = "W0005"; // array-wrapped range in for loop
pub const W0006: &str = "W0006"; // deprecated item reference
