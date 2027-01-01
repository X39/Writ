use crate::ast::{
    AsmAttributeDef, AsmComponentSlot, AsmContract, AsmContractMethod, AsmExport, AsmExtern,
    AsmExternFn, AsmField, AsmGlobal, AsmImpl, AsmInstruction, AsmLocaleDef, AsmMethod,
    AsmMethodRef, AsmMethodSig, AsmModule, AsmOperand, AsmParam, AsmRegDecl, AsmStatement, AsmType,
    AsmTypeKind, AsmTypeRef, AsmVariant,
};
use crate::error::AssembleError;
use crate::lexer::{Token, TokenKind};
use writ_module::{MetadataToken, tables::ComponentInit};

const FLAG_PUBLIC: u16 = 1 << 0;

const FIELD_FLAG_HAS_DEFAULT: u16 = 1 << 1;
const FIELD_FLAG_COMPONENT: u16 = 1 << 2;
const FIELD_FLAG_READONLY: u16 = 1 << 3;

const METHOD_FLAG_STATIC: u16 = 1 << 1;
const METHOD_FLAG_MUT_SELF: u16 = 1 << 2;
const METHOD_HOOK_SHIFT: u16 = 3;
const METHOD_HOOK_MASK: u16 = 0x07 << METHOD_HOOK_SHIFT;
const METHOD_FLAG_INTRINSIC: u16 = 1 << 7;
const METHOD_FLAG_DIALOGUE: u16 = 1 << 8;

const GLOBAL_FLAG_CONST: u16 = 1 << 1;
const GLOBAL_FLAG_MUTABLE: u16 = 1 << 2;

#[derive(Clone, Copy)]
enum FlagContext {
    TypeDef,
    FieldDef,
    MethodDef,
    GlobalDef,
    ExternDef,
}

impl FlagContext {
    fn name(self) -> &'static str {
        match self {
            Self::TypeDef => "TypeDef",
            Self::FieldDef => "FieldDef",
            Self::MethodDef => "MethodDef",
            Self::GlobalDef => "GlobalDef",
            Self::ExternDef => "ExternDef",
        }
    }
}

#[derive(Clone, Copy)]
enum ParsedFlag {
    Bit(u16),
    MethodHook(u16),
}

/// Recursive-descent parser for the `.writil` text format.
///
/// Produces an `AsmModule` AST from a token sequence. Collects multiple
/// errors via synchronization rather than failing on the first error.
pub struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    errors: Vec<AssembleError>,
}

impl<'a> Parser<'a> {
    pub fn new(tokens: &'a [Token]) -> Self {
        Parser {
            tokens,
            pos: 0,
            errors: Vec::new(),
        }
    }

    // ── Core navigation ─────────────────────────────────────────

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or(self.tokens.last().unwrap())
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn at_end(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek_kind(), TokenKind::Newline) {
            self.pos += 1;
        }
    }

    fn expect_directive(&mut self, name: &str) -> bool {
        self.skip_newlines();
        if let TokenKind::Directive(d) = self.peek_kind()
            && d == name
        {
            self.pos += 1;
            return true;
        }
        let tok = self.peek();
        self.errors.push(AssembleError::new(
            format!("expected '.{}' directive", name),
            tok.line,
            tok.col,
        ));
        false
    }

    fn expect_string(&mut self) -> Option<String> {
        self.skip_newlines();
        if let TokenKind::StringLit(s) = self.peek_kind() {
            let s = s.clone();
            self.pos += 1;
            return Some(s);
        }
        let tok = self.peek();
        self.errors.push(AssembleError::new(
            "expected string literal",
            tok.line,
            tok.col,
        ));
        None
    }

    fn expect_ident(&mut self) -> Option<String> {
        self.skip_newlines();
        if let TokenKind::Ident(s) = self.peek_kind() {
            let s = s.clone();
            self.pos += 1;
            return Some(s);
        }
        let tok = self.peek();
        self.errors
            .push(AssembleError::new("expected identifier", tok.line, tok.col));
        None
    }

    fn expect_int(&mut self) -> Option<i64> {
        self.skip_newlines();
        if let TokenKind::IntLit(v) = self.peek_kind() {
            let v = *v;
            self.pos += 1;
            return Some(v);
        }
        let tok = self.peek();
        self.errors.push(AssembleError::new(
            "expected integer literal",
            tok.line,
            tok.col,
        ));
        None
    }

    fn expect_token(&mut self, expected: &TokenKind) -> bool {
        self.skip_newlines();
        if std::mem::discriminant(self.peek_kind()) == std::mem::discriminant(expected) {
            self.pos += 1;
            return true;
        }
        let tok = self.peek();
        self.errors.push(AssembleError::new(
            format!("expected {:?}", expected),
            tok.line,
            tok.col,
        ));
        false
    }

    /// Skip tokens until we reach a synchronization point: `}`, a directive at
    /// the start of a line, or EOF.
    fn synchronize(&mut self) {
        loop {
            match self.peek_kind() {
                TokenKind::CloseBrace | TokenKind::Eof => break,
                TokenKind::Directive(_) => break,
                _ => {
                    self.pos += 1;
                }
            }
        }
    }

    // ── Parse functions ─────────────────────────────────────────

    /// Parse the top-level `.module` block.
    pub fn parse_module(&mut self) -> AsmModule {
        self.skip_newlines();
        let mut module = AsmModule {
            name: String::new(),
            version: String::new(),
            externs: Vec::new(),
            types: Vec::new(),
            contracts: Vec::new(),
            impls: Vec::new(),
            globals: Vec::new(),
            extern_fns: Vec::new(),
            methods: Vec::new(),
            exports: Vec::new(),
            component_slots: Vec::new(),
            locale_defs: Vec::new(),
            attribute_defs: Vec::new(),
        };

        if !self.expect_directive("module") {
            return module;
        }

        module.name = self.expect_string().unwrap_or_default();
        module.version = self.expect_string().unwrap_or_default();

        if !self.expect_token(&TokenKind::OpenBrace) {
            return module;
        }

        // Parse module items until closing brace
        loop {
            self.skip_newlines();
            if self.at_end() || matches!(self.peek_kind(), TokenKind::CloseBrace) {
                break;
            }

            // Clone the directive name to avoid borrow issues
            let directive_name = if let TokenKind::Directive(d) = self.peek_kind() {
                Some(d.clone())
            } else {
                None
            };

            if let Some(dir) = directive_name {
                match dir.as_str() {
                    "type" => {
                        if let Some(t) = self.parse_type() {
                            module.types.push(t);
                        }
                    }
                    "contract" => {
                        if let Some(c) = self.parse_contract() {
                            module.contracts.push(c);
                        }
                    }
                    "impl" => {
                        if let Some(i) = self.parse_impl() {
                            module.impls.push(i);
                        }
                    }
                    "method" => {
                        if let Some(m) = self.parse_method() {
                            module.methods.push(m);
                        }
                    }
                    "extern" => {
                        if let Some(ext) = self.parse_extern() {
                            module.externs.push(ext);
                        }
                    }
                    "global" => {
                        if let Some(g) = self.parse_global() {
                            module.globals.push(g);
                        }
                    }
                    "extern_fn" => {
                        if let Some(ef) = self.parse_extern_fn() {
                            module.extern_fns.push(ef);
                        }
                    }
                    "export" => {
                        if let Some(e) = self.parse_export() {
                            module.exports.push(e);
                        }
                    }
                    "component_slot" => {
                        if let Some(cs) = self.parse_component_slot() {
                            module.component_slots.push(cs);
                        }
                    }
                    "locale" => {
                        if let Some(ld) = self.parse_locale() {
                            module.locale_defs.push(ld);
                        }
                    }
                    "attribute" => {
                        if let Some(ad) = self.parse_attribute() {
                            module.attribute_defs.push(ad);
                        }
                    }
                    other => {
                        let tok = self.peek();
                        self.errors.push(AssembleError::new(
                            format!("unknown directive '.{}'", other),
                            tok.line,
                            tok.col,
                        ));
                        self.synchronize();
                    }
                }
            } else {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected directive or '}'",
                    tok.line,
                    tok.col,
                ));
                self.synchronize();
            }
        }

        self.expect_token(&TokenKind::CloseBrace);

        module
    }

    fn parse_type(&mut self) -> Option<AsmType> {
        self.pos += 1; // consume .type
        let name = self.expect_string()?;

        // Parse kind
        let kind_str = self.expect_ident()?;
        let kind = match kind_str.to_lowercase().as_str() {
            "struct" => AsmTypeKind::Struct,
            "enum" => AsmTypeKind::Enum,
            "entity" => AsmTypeKind::Entity,
            "component" => AsmTypeKind::Component,
            "class" => AsmTypeKind::Class,
            _ => {
                let tok = &self.tokens[self.pos - 1];
                self.errors.push(AssembleError::new(
                    format!("unknown type kind '{}'", kind_str),
                    tok.line,
                    tok.col,
                ));
                AsmTypeKind::Struct
            }
        };

        // Parse optional flags before the block
        let flags = self.parse_flags(FlagContext::TypeDef);

        if !self.expect_token(&TokenKind::OpenBrace) {
            self.synchronize();
            return Some(AsmType {
                name,
                kind,
                flags,
                fields: Vec::new(),
                variants: Vec::new(),
                methods: Vec::new(),
            });
        }

        let mut fields = Vec::new();
        let mut variants: Vec<AsmVariant> = Vec::new();
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_end() || matches!(self.peek_kind(), TokenKind::CloseBrace) {
                break;
            }
            let is_field = matches!(self.peek_kind(), TokenKind::Directive(d) if d == "field");
            let is_variant = matches!(self.peek_kind(), TokenKind::Directive(d) if d == "variant");
            let is_method = matches!(self.peek_kind(), TokenKind::Directive(d) if d == "method");
            let is_directive = matches!(self.peek_kind(), TokenKind::Directive(_));

            if (is_variant && kind != AsmTypeKind::Enum)
                || (is_field && kind == AsmTypeKind::Enum && variants.is_empty())
            {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "only an enum has variants, and each of its fields follows one",
                    tok.line,
                    tok.col,
                ));
                self.pos += 1;
                self.synchronize();
            } else if is_field {
                if let Some(f) = self.parse_field() {
                    fields.push(f);
                    if let Some(variant) = variants.last_mut() {
                        variant.field_count += 1;
                    }
                }
            } else if is_variant {
                self.pos += 1;
                let name = self.expect_string()?;
                let braces = matches!(self.peek_kind(), TokenKind::Ident(word) if word == "braces");
                self.pos += usize::from(braces);
                variants.push(AsmVariant {
                    name,
                    braces,
                    field_count: 0,
                });
            } else if is_method {
                if let Some(method) = self.parse_method() {
                    methods.push(method);
                }
            } else if is_directive {
                let tok = self.peek();
                let d = if let TokenKind::Directive(d) = self.peek_kind() {
                    d.clone()
                } else {
                    String::new()
                };
                self.errors.push(AssembleError::new(
                    format!(
                        "expected '.field', '.variant' or '.method' inside .type, got '.{}'",
                        d
                    ),
                    tok.line,
                    tok.col,
                ));
                self.pos += 1;
                self.synchronize();
            } else {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected '.field', '.variant', '.method', or '}'",
                    tok.line,
                    tok.col,
                ));
                self.synchronize();
            }
        }

        self.expect_token(&TokenKind::CloseBrace);
        Some(AsmType {
            name,
            kind,
            flags,
            fields,
            variants,
            methods,
        })
    }

    fn parse_field(&mut self) -> Option<AsmField> {
        self.pos += 1; // consume .field
        let name = self.expect_string()?;
        let type_ref = self.parse_type_ref()?;
        let flags = self.parse_flags(FlagContext::FieldDef);
        let init = if self.take_init() {
            Some(self.expect_int()? as u32)
        } else {
            None
        };
        Some(AsmField {
            name,
            type_ref,
            flags,
            init,
        })
    }

    fn parse_contract(&mut self) -> Option<AsmContract> {
        self.pos += 1; // consume .contract
        let name = self.expect_string()?;

        // Parse optional generic params: <T, U>
        let mut generic_params = Vec::new();
        self.skip_newlines();
        if matches!(self.peek_kind(), TokenKind::LAngle) {
            self.pos += 1; // consume <
            loop {
                self.skip_newlines();
                if matches!(self.peek_kind(), TokenKind::RAngle) {
                    self.pos += 1;
                    break;
                }
                if let Some(param) = self.expect_ident() {
                    generic_params.push(param);
                }
                self.skip_newlines();
                if matches!(self.peek_kind(), TokenKind::Comma) {
                    self.pos += 1;
                }
            }
        }

        if !self.expect_token(&TokenKind::OpenBrace) {
            self.synchronize();
            return Some(AsmContract {
                name,
                methods: Vec::new(),
                generic_params,
            });
        }

        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_end() || matches!(self.peek_kind(), TokenKind::CloseBrace) {
                break;
            }
            let is_method = matches!(self.peek_kind(), TokenKind::Directive(d) if d == "method");
            let is_directive = matches!(self.peek_kind(), TokenKind::Directive(_));

            if is_method {
                if let Some(m) = self.parse_contract_method() {
                    methods.push(m);
                }
            } else if is_directive {
                let tok = self.peek();
                let d = if let TokenKind::Directive(d) = self.peek_kind() {
                    d.clone()
                } else {
                    String::new()
                };
                self.errors.push(AssembleError::new(
                    format!("expected '.method' inside .contract, got '.{}'", d),
                    tok.line,
                    tok.col,
                ));
                self.pos += 1;
                self.synchronize();
            } else {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected '.method' or '}'",
                    tok.line,
                    tok.col,
                ));
                self.synchronize();
            }
        }

        self.expect_token(&TokenKind::CloseBrace);
        Some(AsmContract {
            name,
            methods,
            generic_params,
        })
    }

    fn parse_contract_method(&mut self) -> Option<AsmContractMethod> {
        self.pos += 1; // consume .method
        let name = self.expect_string()?;

        // Parse signature: (type, type) -> return_type
        let signature = self.parse_method_sig()?;

        // Parse slot keyword and number
        self.skip_newlines();
        if let TokenKind::Ident(s) = self.peek_kind()
            && s.to_lowercase() == "slot"
        {
            self.pos += 1;
        }
        let slot = self.expect_int()? as u16;

        Some(AsmContractMethod {
            name,
            signature,
            slot,
        })
    }

    fn parse_method_sig(&mut self) -> Option<AsmMethodSig> {
        if !self.expect_token(&TokenKind::OpenParen) {
            return None;
        }

        let mut params = Vec::new();
        self.skip_newlines();
        if !matches!(self.peek_kind(), TokenKind::CloseParen) {
            if let Some(t) = self.parse_type_ref() {
                params.push(t);
            }
            while matches!(self.peek_kind(), TokenKind::Comma) {
                self.pos += 1; // consume comma
                if let Some(t) = self.parse_type_ref() {
                    params.push(t);
                }
            }
        }

        self.expect_token(&TokenKind::CloseParen);

        // Parse -> return_type
        self.skip_newlines();
        let return_type = if matches!(self.peek_kind(), TokenKind::Arrow) {
            self.pos += 1;
            self.parse_type_ref().unwrap_or(AsmTypeRef::Void)
        } else {
            AsmTypeRef::Void
        };

        Some(AsmMethodSig {
            params,
            return_type,
        })
    }

    fn parse_impl(&mut self) -> Option<AsmImpl> {
        self.pos += 1; // consume .impl
        let type_name = self.expect_ident()?;

        self.expect_token(&TokenKind::Colon);
        let contract_name = self.expect_ident()?;

        if !self.expect_token(&TokenKind::OpenBrace) {
            self.synchronize();
            return Some(AsmImpl {
                type_name,
                contract_name,
                methods: Vec::new(),
            });
        }

        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_end() || matches!(self.peek_kind(), TokenKind::CloseBrace) {
                break;
            }
            let is_method = matches!(self.peek_kind(), TokenKind::Directive(d) if d == "method");
            let is_directive = matches!(self.peek_kind(), TokenKind::Directive(_));

            if is_method {
                if let Some(m) = self.parse_method() {
                    methods.push(m);
                }
            } else if is_directive {
                let tok = self.peek();
                let d = if let TokenKind::Directive(d) = self.peek_kind() {
                    d.clone()
                } else {
                    String::new()
                };
                self.errors.push(AssembleError::new(
                    format!("expected '.method' inside .impl, got '.{}'", d),
                    tok.line,
                    tok.col,
                ));
                self.synchronize();
            } else {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected '.method' or '}'",
                    tok.line,
                    tok.col,
                ));
                self.synchronize();
            }
        }

        self.expect_token(&TokenKind::CloseBrace);
        Some(AsmImpl {
            type_name,
            contract_name,
            methods,
        })
    }

    fn parse_method(&mut self) -> Option<AsmMethod> {
        self.pos += 1; // consume .method
        let name = self.expect_string()?;

        // Parse parameters: (name type, name type) or (type, type)
        if !self.expect_token(&TokenKind::OpenParen) {
            self.synchronize();
            return None;
        }

        let mut params = Vec::new();
        self.skip_newlines();
        if !matches!(self.peek_kind(), TokenKind::CloseParen) {
            if let Some(p) = self.parse_param() {
                params.push(p);
            }
            while matches!(self.peek_kind(), TokenKind::Comma) {
                self.pos += 1; // consume comma
                if let Some(p) = self.parse_param() {
                    params.push(p);
                }
            }
        }

        self.expect_token(&TokenKind::CloseParen);

        // Parse -> return_type
        self.skip_newlines();
        let return_type = if matches!(self.peek_kind(), TokenKind::Arrow) {
            self.pos += 1;
            self.parse_type_ref().unwrap_or(AsmTypeRef::Void)
        } else {
            AsmTypeRef::Void
        };

        // Parse optional flags
        let flags = self.parse_flags(FlagContext::MethodDef);

        if !self.expect_token(&TokenKind::OpenBrace) {
            self.synchronize();
            return Some(AsmMethod {
                name,
                params,
                return_type,
                registers: Vec::new(),
                body: Vec::new(),
                flags,
            });
        }

        // Parse register declarations and instructions
        let mut registers = Vec::new();
        let mut body = Vec::new();

        loop {
            self.skip_newlines();
            if self.at_end() || matches!(self.peek_kind(), TokenKind::CloseBrace) {
                break;
            }

            let is_reg = matches!(self.peek_kind(), TokenKind::Directive(d) if d == "reg");
            let is_label = matches!(self.peek_kind(), TokenKind::Label(_));
            let is_ident = matches!(self.peek_kind(), TokenKind::Ident(_));

            if is_reg {
                if let Some(r) = self.parse_reg_decl() {
                    registers.push(r);
                }
            } else if is_label {
                let label_name = if let TokenKind::Label(n) = self.peek_kind() {
                    n.clone()
                } else {
                    unreachable!()
                };
                self.pos += 1;
                body.push(AsmStatement::Label(label_name));
            } else if is_ident {
                if let Some(instr) = self.parse_instruction() {
                    body.push(AsmStatement::Instruction(instr));
                }
            } else {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected instruction, label, '.reg', or '}'",
                    tok.line,
                    tok.col,
                ));
                self.pos += 1;
            }
        }

        self.expect_token(&TokenKind::CloseBrace);

        Some(AsmMethod {
            name,
            params,
            return_type,
            registers,
            body,
            flags,
        })
    }

    fn parse_param(&mut self) -> Option<AsmParam> {
        self.skip_newlines();

        // Special case: register-like param names (r0, r1)
        if let TokenKind::Register(n) = self.peek_kind() {
            let name = format!("r{}", n);
            self.pos += 1;
            let type_ref = self.parse_type_ref()?;
            return Some(AsmParam { name, type_ref });
        }

        // Check if this is a named param
        if let TokenKind::Ident(id) = self.peek_kind() {
            let id_clone = id.clone();
            // If this identifier is a type keyword, it's probably a type-only param
            if is_type_keyword(&id_clone) {
                let type_ref = self.parse_type_ref()?;
                return Some(AsmParam {
                    name: String::new(),
                    type_ref,
                });
            }
            // Otherwise peek ahead: if followed by another type-like token, it's a named param
            if self.pos + 1 < self.tokens.len() {
                let next_kind = &self.tokens[self.pos + 1].kind;
                match next_kind {
                    TokenKind::Ident(_) | TokenKind::Directive(_) => {
                        // Named param
                        self.pos += 1;
                        let type_ref = self.parse_type_ref()?;
                        return Some(AsmParam {
                            name: id_clone,
                            type_ref,
                        });
                    }
                    _ => {}
                }
            }
            // Just a type
            let type_ref = self.parse_type_ref()?;
            return Some(AsmParam {
                name: String::new(),
                type_ref,
            });
        }

        let type_ref = self.parse_type_ref()?;
        Some(AsmParam {
            name: String::new(),
            type_ref,
        })
    }

    fn parse_reg_decl(&mut self) -> Option<AsmRegDecl> {
        self.pos += 1; // consume .reg
        self.skip_newlines();

        let index = if let TokenKind::Register(n) = self.peek_kind() {
            let n = *n;
            self.pos += 1;
            n
        } else {
            let tok = self.peek();
            self.errors.push(AssembleError::new(
                "expected register (e.g., r0)",
                tok.line,
                tok.col,
            ));
            return None;
        };

        let type_ref = self.parse_type_ref()?;
        Some(AsmRegDecl { index, type_ref })
    }

    fn parse_instruction(&mut self) -> Option<AsmInstruction> {
        self.skip_newlines();
        let line = self.peek().line;
        let col = self.peek().col;

        let mnemonic = if let TokenKind::Ident(s) = self.peek_kind() {
            let m = s.clone();
            self.pos += 1;
            m
        } else {
            return None;
        };

        // Parse operands until newline, EOF, or closing brace
        let mut operands = Vec::new();
        loop {
            match self.peek_kind() {
                TokenKind::Newline | TokenKind::Eof | TokenKind::CloseBrace => break,
                _ => {}
            }

            if !operands.is_empty() {
                // Expect comma between operands
                if matches!(self.peek_kind(), TokenKind::Comma) {
                    self.pos += 1;
                }
            }

            if let Some(op) = self.parse_operand() {
                operands.push(op);
            } else {
                // Failed to parse operand, skip to next line
                while !matches!(
                    self.peek_kind(),
                    TokenKind::Newline | TokenKind::Eof | TokenKind::CloseBrace
                ) {
                    self.pos += 1;
                }
                break;
            }
        }

        Some(AsmInstruction {
            mnemonic,
            operands,
            line,
            col,
        })
    }

    fn parse_operand(&mut self) -> Option<AsmOperand> {
        match self.peek_kind() {
            TokenKind::Register(n) => {
                let n = *n;
                self.pos += 1;
                Some(AsmOperand::Register(n))
            }
            TokenKind::IntLit(v) => {
                let v = *v;
                self.pos += 1;
                Some(AsmOperand::IntLit(v))
            }
            TokenKind::FloatLit(v) => {
                let v = *v;
                self.pos += 1;
                Some(AsmOperand::FloatLit(v))
            }
            TokenKind::StringLit(s) => {
                let s = s.clone();
                self.pos += 1;
                Some(AsmOperand::StringLit(s))
            }
            TokenKind::LabelRef(name) => {
                let name = name.clone();
                self.pos += 1;
                Some(AsmOperand::LabelRef(name))
            }
            TokenKind::Ident(s) => {
                let s_clone = s.clone();

                // Check for token(...) syntax
                if s_clone == "token"
                    && self.pos + 1 < self.tokens.len()
                    && matches!(self.tokens[self.pos + 1].kind, TokenKind::OpenParen)
                {
                    self.pos += 1; // consume "token"
                    self.pos += 1; // consume "("
                    if let Some(v) = self.expect_int() {
                        self.expect_token(&TokenKind::CloseParen);
                        return Some(AsmOperand::Token(v as u32));
                    }
                    return None;
                }

                // Check for qualified ref: TypeName::member
                if self.pos + 1 < self.tokens.len()
                    && matches!(self.tokens[self.pos + 1].kind, TokenKind::DoubleColon)
                {
                    self.pos += 1; // consume ident
                    self.pos += 1; // consume ::
                    if let TokenKind::Ident(member) = self.peek_kind() {
                        let member = member.clone();
                        self.pos += 1;
                        return Some(AsmOperand::MethodRef(AsmMethodRef {
                            type_name: Some(s_clone),
                            method_name: member,
                            module_name: None,
                        }));
                    }
                }

                // Just an identifier - use as type ref in instruction context
                self.pos += 1;
                if is_type_keyword(&s_clone) {
                    Some(AsmOperand::TypeRef(keyword_to_type_ref(&s_clone)))
                } else {
                    Some(AsmOperand::TypeRef(AsmTypeRef::Named(s_clone)))
                }
            }
            TokenKind::OpenBracket => {
                // Cross-module reference: [Module]Type::method
                self.pos += 1; // consume [
                let module_name = if let TokenKind::Ident(s) = self.peek_kind() {
                    let s = s.clone();
                    self.pos += 1;
                    s
                } else {
                    let tok = self.peek();
                    self.errors.push(AssembleError::new(
                        "expected module name",
                        tok.line,
                        tok.col,
                    ));
                    return None;
                };
                self.expect_token(&TokenKind::CloseBracket);

                let type_name = if let TokenKind::Ident(s) = self.peek_kind() {
                    let s = s.clone();
                    self.pos += 1;
                    s
                } else {
                    let tok = self.peek();
                    self.errors
                        .push(AssembleError::new("expected type name", tok.line, tok.col));
                    return None;
                };

                self.expect_token(&TokenKind::DoubleColon);

                let method_name = if let TokenKind::Ident(s) = self.peek_kind() {
                    let s = s.clone();
                    self.pos += 1;
                    s
                } else {
                    let tok = self.peek();
                    self.errors.push(AssembleError::new(
                        "expected method name",
                        tok.line,
                        tok.col,
                    ));
                    return None;
                };

                Some(AsmOperand::MethodRef(AsmMethodRef {
                    type_name: Some(type_name),
                    method_name,
                    module_name: Some(module_name),
                }))
            }
            _ => None,
        }
    }

    fn parse_type_ref(&mut self) -> Option<AsmTypeRef> {
        self.skip_newlines();

        // Handle blob(...) as an identifier
        let is_blob_ident = matches!(self.peek_kind(), TokenKind::Ident(s) if s == "blob");

        if is_blob_ident {
            self.pos += 1;
            return self.parse_blob_literal();
        }

        match self.peek_kind() {
            TokenKind::Ident(s) => {
                let mut s_clone = s.clone();
                self.pos += 1;

                // Preserve namespace-qualified constructor identity (for example
                // `writ::Option<int>`) in format-v7 generic signatures.
                while matches!(self.peek_kind(), TokenKind::DoubleColon) {
                    self.pos += 1;
                    let TokenKind::Ident(segment) = self.peek_kind() else {
                        break;
                    };
                    s_clone.push_str("::");
                    s_clone.push_str(segment);
                    self.pos += 1;
                }

                // Check for generic: Name<T>
                if matches!(self.peek_kind(), TokenKind::LAngle) {
                    self.pos += 1; // consume <
                    let mut args = Vec::new();
                    loop {
                        self.skip_newlines();
                        if matches!(self.peek_kind(), TokenKind::RAngle) {
                            self.pos += 1;
                            break;
                        }
                        if let Some(arg) = self.parse_type_ref() {
                            args.push(arg);
                        } else {
                            break;
                        }
                        if matches!(self.peek_kind(), TokenKind::Comma) {
                            self.pos += 1;
                        }
                    }

                    // Array<T> is a special case
                    let lower = s_clone.to_lowercase();
                    if lower == "array" && args.len() == 1 {
                        return Some(AsmTypeRef::Array(Box::new(
                            args.into_iter().next().unwrap(),
                        )));
                    }
                    return Some(AsmTypeRef::Generic(s_clone, args));
                }

                // Primitive type keywords
                if is_type_keyword(&s_clone) {
                    Some(keyword_to_type_ref(&s_clone))
                } else {
                    Some(AsmTypeRef::Named(s_clone))
                }
            }
            TokenKind::Directive(d) if d == "blob" => {
                self.pos += 1;
                self.parse_blob_literal()
            }
            _ => {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected type reference",
                    tok.line,
                    tok.col,
                ));
                None
            }
        }
    }

    fn parse_blob_literal(&mut self) -> Option<AsmTypeRef> {
        if !self.expect_token(&TokenKind::OpenParen) {
            return None;
        }
        let mut bytes = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek_kind(), TokenKind::CloseParen) {
                self.pos += 1;
                break;
            }
            if let TokenKind::IntLit(v) = self.peek_kind() {
                bytes.push(*v as u8);
                self.pos += 1;
            } else {
                let tok = self.peek();
                self.errors.push(AssembleError::new(
                    "expected byte value in blob literal",
                    tok.line,
                    tok.col,
                ));
                break;
            }
        }
        Some(AsmTypeRef::RawBlob(bytes))
    }

    fn parse_flags(&mut self, context: FlagContext) -> u16 {
        let mut flags = 0u16;
        loop {
            self.skip_newlines();
            match self.peek_kind() {
                TokenKind::Ident(word) if word == "init" => break,
                TokenKind::Ident(word) => {
                    let word = word.to_lowercase();
                    let parsed = match (context, word.as_str()) {
                        (_, "pub") => Some(ParsedFlag::Bit(FLAG_PUBLIC)),
                        (FlagContext::FieldDef, "has_default") => {
                            Some(ParsedFlag::Bit(FIELD_FLAG_HAS_DEFAULT))
                        }
                        (FlagContext::FieldDef, "component") => {
                            Some(ParsedFlag::Bit(FIELD_FLAG_COMPONENT))
                        }
                        (FlagContext::FieldDef, "readonly") => {
                            Some(ParsedFlag::Bit(FIELD_FLAG_READONLY))
                        }
                        (FlagContext::MethodDef, "static") => {
                            Some(ParsedFlag::Bit(METHOD_FLAG_STATIC))
                        }
                        (FlagContext::MethodDef, "mut_self") => {
                            Some(ParsedFlag::Bit(METHOD_FLAG_MUT_SELF))
                        }
                        (FlagContext::MethodDef, "hook_create") => Some(ParsedFlag::MethodHook(1)),
                        (FlagContext::MethodDef, "hook_destroy") => Some(ParsedFlag::MethodHook(2)),
                        (FlagContext::MethodDef, "hook_finalize") => {
                            Some(ParsedFlag::MethodHook(3))
                        }
                        (FlagContext::MethodDef, "hook_serialize") => {
                            Some(ParsedFlag::MethodHook(4))
                        }
                        (FlagContext::MethodDef, "hook_deserialize") => {
                            Some(ParsedFlag::MethodHook(5))
                        }
                        (FlagContext::MethodDef, "hook_interact") => {
                            Some(ParsedFlag::MethodHook(6))
                        }
                        (FlagContext::MethodDef, "intrinsic") => {
                            Some(ParsedFlag::Bit(METHOD_FLAG_INTRINSIC))
                        }
                        (FlagContext::MethodDef, "dialogue") => {
                            Some(ParsedFlag::Bit(METHOD_FLAG_DIALOGUE))
                        }
                        (FlagContext::GlobalDef, "mut") => {
                            Some(ParsedFlag::Bit(GLOBAL_FLAG_MUTABLE))
                        }
                        (FlagContext::GlobalDef, "const") => {
                            Some(ParsedFlag::Bit(GLOBAL_FLAG_CONST))
                        }
                        _ => None,
                    };

                    self.pos += 1;
                    match parsed {
                        Some(ParsedFlag::Bit(bit)) => flags |= bit,
                        Some(ParsedFlag::MethodHook(hook)) => {
                            if flags & METHOD_HOOK_MASK != 0 {
                                let tok = &self.tokens[self.pos - 1];
                                self.errors.push(AssembleError::new(
                                    "MethodDef may specify only one lifecycle hook flag",
                                    tok.line,
                                    tok.col,
                                ));
                            } else {
                                flags |= hook << METHOD_HOOK_SHIFT;
                            }
                        }
                        None => {
                            let tok = &self.tokens[self.pos - 1];
                            self.errors.push(AssembleError::new(
                                format!("invalid {} flag '{}'", context.name(), word),
                                tok.line,
                                tok.col,
                            ));
                        }
                    }
                }
                TokenKind::IntLit(v) => {
                    let value = *v;
                    let tok = self.peek().clone();
                    self.pos += 1;
                    match u16::try_from(value) {
                        Ok(value) => flags |= value,
                        Err(_) => self.errors.push(AssembleError::new(
                            format!("{} flags must be in the u16 range", context.name()),
                            tok.line,
                            tok.col,
                        )),
                    }
                    // A numeric literal denotes an exact bitset (possibly ORed with
                    // preceding names), so it terminates the flag list.
                    break;
                }
                _ => break,
            }
        }
        flags
    }

    fn parse_extern(&mut self) -> Option<AsmExtern> {
        self.pos += 1; // consume .extern
        let name = self.expect_string()?;
        let min_version = self.expect_string()?;
        Some(AsmExtern { name, min_version })
    }

    fn parse_global(&mut self) -> Option<AsmGlobal> {
        self.pos += 1; // consume .global
        let name = self.expect_string()?;
        let type_ref = self.parse_type_ref()?;
        let flags = self.parse_flags(FlagContext::GlobalDef);
        let init = if self.take_init() {
            Some(self.expect_int()? as u32)
        } else {
            None
        };
        Some(AsmGlobal {
            name,
            type_ref,
            flags,
            init,
        })
    }

    fn parse_extern_fn(&mut self) -> Option<AsmExternFn> {
        self.pos += 1; // consume .extern_fn
        let name = self.expect_string()?;
        let signature = self.parse_method_sig()?;
        let import_name = self.expect_string()?;
        let flags = self.parse_flags(FlagContext::ExternDef);
        Some(AsmExternFn {
            name,
            signature,
            import_name,
            flags,
        })
    }

    fn parse_export(&mut self) -> Option<AsmExport> {
        self.pos += 1; // consume .export
        let name = self.expect_string()?;
        let kind_str = self.expect_ident()?;
        let item_kind = match kind_str.to_lowercase().as_str() {
            "method" => 0u8,
            "type" => 1u8,
            "global" => 2u8,
            _ => {
                let tok = &self.tokens[self.pos - 1];
                self.errors.push(AssembleError::new(
                    format!(
                        "unknown export kind '{}', expected method|type|global",
                        kind_str
                    ),
                    tok.line,
                    tok.col,
                ));
                0u8
            }
        };
        let item_token = self.expect_int()? as u32;
        Some(AsmExport {
            name,
            item_kind,
            item_token,
        })
    }

    fn parse_component_slot(&mut self) -> Option<AsmComponentSlot> {
        self.pos += 1; // consume .component_slot
        let owner_entity = self.expect_int()? as u32;
        let component_type = self.expect_int()? as u32;
        let mut init = Vec::new();
        while self.take_init() {
            init.push(ComponentInit {
                field: MetadataToken(self.expect_int()? as u32),
                method: MetadataToken(self.expect_int()? as u32),
            });
        }
        Some(AsmComponentSlot {
            owner_entity,
            component_type,
            init,
        })
    }

    /// Consume the word `init` if it is next.
    fn take_init(&mut self) -> bool {
        let next = matches!(self.peek_kind(), TokenKind::Ident(word) if word == "init");
        self.pos += usize::from(next);
        next
    }

    fn parse_locale(&mut self) -> Option<AsmLocaleDef> {
        self.pos += 1; // consume .locale
        let dlg_method = self.expect_int()? as u32;
        let locale = self.expect_string()?;
        let loc_method = self.expect_int()? as u32;
        Some(AsmLocaleDef {
            dlg_method,
            locale,
            loc_method,
        })
    }

    fn parse_attribute(&mut self) -> Option<AsmAttributeDef> {
        self.pos += 1; // consume .attribute
        let owner = self.expect_int()? as u32;
        let owner_kind = self.expect_int()? as u8;
        let name = self.expect_string()?;
        Some(AsmAttributeDef {
            owner,
            owner_kind,
            name,
        })
    }
}

/// Parse tokens into an AsmModule, collecting errors.
pub fn parse(tokens: &[Token]) -> Result<AsmModule, Vec<AssembleError>> {
    let mut parser = Parser::new(tokens);
    let module = parser.parse_module();
    if parser.errors.is_empty() {
        Ok(module)
    } else {
        Err(parser.errors)
    }
}

/// Check if an identifier is a primitive type keyword.
fn is_type_keyword(s: &str) -> bool {
    matches!(
        s.to_lowercase().as_str(),
        "int" | "float" | "bool" | "string" | "void"
    )
}

/// Convert a type keyword to the corresponding AsmTypeRef.
fn keyword_to_type_ref(s: &str) -> AsmTypeRef {
    match s.to_lowercase().as_str() {
        "int" => AsmTypeRef::Int,
        "float" => AsmTypeRef::Float,
        "bool" => AsmTypeRef::Bool,
        "string" => AsmTypeRef::String_,
        "void" => AsmTypeRef::Void,
        _ => AsmTypeRef::Named(s.to_string()),
    }
}
