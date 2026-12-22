//! Recursive-descent parser for the Phase 1 core subset.
//! Never panics on bad input: every failure is a `Diag` with a span.

use crate::ast::*;
use crate::lexer::{is_reserved, Diag, Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 400;

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser {
            toks,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> &Token {
        &self.toks[usize::min(self.pos, self.toks.len() - 1)]
    }

    fn peek2(&self) -> &Token {
        &self.toks[usize::min(self.pos + 1, self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn err(&self, msg: impl Into<String>) -> Diag {
        let t = self.peek();
        Diag::new(t.line, t.col, msg)
    }

    fn at_sym(&self, s: &str) -> bool {
        matches!(&self.peek().tok, Tok::Sym(x) if x == s)
    }

    fn at_kw(&self, s: &str) -> bool {
        matches!(&self.peek().tok, Tok::Ident(x) if x == s)
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        if self.at_sym(s) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, s: &str) -> bool {
        if self.at_kw(s) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, s: &str) -> Result<(), Diag> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err(self.err(format!("expected `{s}`, found `{}`", self.peek().raw)))
        }
    }

    fn ident(&mut self) -> Result<String, Diag> {
        match &self.peek().tok {
            Tok::Ident(name) => {
                let name = name.clone();
                self.bump();
                Ok(name)
            }
            _ => Err(self.err(format!("expected identifier, found `{}`", self.peek().raw))),
        }
    }

    fn binding_name(&mut self) -> Result<String, Diag> {
        let t = self.peek().clone();
        let name = self.ident()?;
        if is_reserved(&name) {
            return Err(Diag::new(
                t.line,
                t.col,
                format!("reserved word `{}` cannot be used as a name", t.raw),
            ));
        }
        Ok(name)
    }

    fn skip_attributes(&mut self) -> Result<(), Diag> {
        while self.at_sym("#") {
            self.bump();
            self.eat_sym("!");
            self.skip_balanced("[", "]")?;
        }
        Ok(())
    }

    fn skip_balanced(&mut self, open: &str, close: &str) -> Result<(), Diag> {
        self.expect_sym(open)?;
        let mut depth = 1usize;
        while depth > 0 {
            match &self.peek().tok {
                Tok::Eof => return Err(self.err("unterminated delimited group")),
                Tok::Sym(s) if s == open => {
                    depth += 1;
                    self.bump();
                }
                Tok::Sym(s) if s == close => {
                    depth -= 1;
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
        Ok(())
    }

    pub fn parse_program(&mut self) -> Result<Program, Diag> {
        let mut prog = Program::default();
        while !matches!(self.peek().tok, Tok::Eof) {
            self.parse_item(&mut prog)?;
        }
        Ok(prog)
    }

    fn parse_item(&mut self, prog: &mut Program) -> Result<(), Diag> {
        self.skip_attributes()?;
        // visibility / qualifier prefixes
        let mut is_unsafe = false;
        let mut is_async = false;
        let mut is_inline = false;
        loop {
            if self.eat_kw("pub") || self.eat_kw("priv") {
                continue;
            }
            if self.eat_kw("inline") {
                is_inline = true;
                continue;
            }
            if self.eat_kw("unsafe") {
                is_unsafe = true;
                continue;
            }
            if self.eat_kw("async") {
                is_async = true;
                continue;
            }
            if self.eat_kw("extern") {
                continue;
            }
            break;
        }
        if self.at_kw("use") || self.at_kw("mod") {
            let line = self.peek().line;
            let is_mod = self.at_kw("mod");
            self.bump();
            let mut path = vec![self.ident()?];
            while self.eat_sym("::") {
                if self.eat_sym("*") {
                    path.push("*".to_string());
                    break;
                }
                path.push(self.ident()?);
            }
            let alias = if self.eat_kw("as") {
                Some(self.ident()?)
            } else {
                None
            };
            self.expect_sym(";")?;
            prog.uses.push(UseDecl {
                path,
                alias,
                is_mod,
                line,
            });
            return Ok(());
        }
        if self.at_kw("macro_rules") || self.at_kw("macro") {
            self.bump();
            self.eat_sym("!");
            let name = self.ident()?;
            // capture the definition body tokens for simple expansion
            let body = self.capture_group()?;
            prog.macros.push(name.clone());
            MACRO_DEFS.with(|d| {
                d.borrow_mut().insert(name, body);
            });
            self.eat_sym(";");
            return Ok(());
        }
        if self.at_kw("struct") {
            self.bump();
            let name = self.ident()?;
            let generics = self.parse_generics()?;
            if self.eat_sym(";") {
                prog.structs.push(StructDecl {
                    name,
                    generics,
                    fields: Vec::new(),
                });
                return Ok(());
            }
            if self.at_sym("(") {
                // tuple struct: fields named 0,1,...
                self.bump();
                let mut fields = Vec::new();
                let mut idx = 0;
                while !self.at_sym(")") {
                    self.eat_kw("pub");
                    self.eat_kw("priv");
                    let ty = self.parse_type()?;
                    fields.push((idx.to_string(), ty));
                    idx += 1;
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
                self.expect_sym(";")?;
                prog.structs.push(StructDecl {
                    name,
                    generics,
                    fields,
                });
                return Ok(());
            }
            self.expect_sym("{")?;
            let mut fields = Vec::new();
            while !self.at_sym("}") {
                self.skip_attributes()?;
                self.eat_kw("pub");
                self.eat_kw("priv");
                let fname = self.ident()?;
                self.expect_sym(":")?;
                let ty = self.parse_type()?;
                fields.push((fname, ty));
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym("}")?;
            prog.structs.push(StructDecl {
                name,
                generics,
                fields,
            });
            return Ok(());
        }
        if self.at_kw("enum") {
            self.bump();
            let name = self.ident()?;
            let generics = self.parse_generics()?;
            self.expect_sym("{")?;
            let mut variants = Vec::new();
            while !self.at_sym("}") {
                self.skip_attributes()?;
                let vname = self.ident()?;
                let payload = if self.eat_sym("(") {
                    let ty = self.parse_type()?;
                    // extra payloads: keep first, skip rest
                    while self.eat_sym(",") {
                        let _ = self.parse_type()?;
                    }
                    self.expect_sym(")")?;
                    Some(ty)
                } else if self.eat_sym("=") {
                    // discriminant
                    let _ = self.parse_expr()?;
                    None
                } else {
                    None
                };
                variants.push((vname, payload));
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym("}")?;
            prog.enums.push(EnumDecl {
                name,
                generics,
                variants,
            });
            return Ok(());
        }
        if self.at_kw("trait") {
            self.bump();
            let name = self.ident()?;
            let _ = self.parse_generics()?;
            let mut supertraits = Vec::new();
            if self.eat_sym(":") {
                loop {
                    let t = self.parse_type()?;
                    supertraits.push(base_name(&t));
                    if !self.eat_sym("+") {
                        break;
                    }
                }
            }
            self.expect_sym("{")?;
            let mut methods = Vec::new();
            let mut assoc_types = Vec::new();
            while !self.at_sym("}") {
                self.skip_attributes()?;
                if self.eat_kw("type") {
                    assoc_types.push(self.ident()?);
                    if self.eat_sym("=") {
                        let _ = self.parse_type()?;
                    }
                    self.expect_sym(";")?;
                    continue;
                }
                methods.push(self.parse_fn()?);
            }
            self.expect_sym("}")?;
            prog.traits.push(TraitDecl {
                name,
                supertraits,
                assoc_types,
                methods,
            });
            return Ok(());
        }
        if self.at_kw("impl") {
            self.bump();
            let _ = self.parse_generics()?;
            let first = self.parse_type()?;
            let (trait_name, type_name) = if self.eat_kw("for") {
                let second = self.parse_type()?;
                (Some(first.name()), base_name(&second))
            } else {
                (None, base_name(&first))
            };
            self.expect_sym("{")?;
            let mut methods = Vec::new();
            while !self.at_sym("}") {
                self.skip_attributes()?;
                self.eat_kw("pub");
                if self.eat_kw("type") {
                    let _ = self.ident()?;
                    if self.eat_sym("=") {
                        let _ = self.parse_type()?;
                    }
                    self.expect_sym(";")?;
                    continue;
                }
                methods.push(self.parse_fn()?);
            }
            self.expect_sym("}")?;
            prog.impls.push(ImplDecl {
                trait_name,
                type_name,
                methods,
            });
            return Ok(());
        }
        if self.at_kw("type") {
            self.bump();
            let name = self.ident()?;
            let _ = self.parse_generics()?;
            self.expect_sym("=")?;
            let ty = self.parse_type()?;
            self.expect_sym(";")?;
            prog.aliases.push((name, ty));
            return Ok(());
        }
        if self.at_kw("const") || self.at_kw("static") {
            let is_const = self.at_kw("const");
            self.bump();
            // const fn
            if self.at_kw("fn") {
                let f = self.parse_fn()?;
                prog.fns.push(f);
                return Ok(());
            }
            self.eat_kw("mut");
            let name = self.ident()?;
            let ty = if self.eat_sym(":") {
                self.parse_type()?
            } else {
                Type::Unknown
            };
            self.expect_sym("=")?;
            let value = self.parse_expr()?;
            self.expect_sym(";")?;
            let _ = is_const;
            prog.consts.push((name, ty, value));
            return Ok(());
        }
        if self.at_kw("decl") {
            self.bump();
            let mut f = self.parse_fn()?;
            f.is_async = f.is_async || is_async;
            f.is_unsafe = f.is_unsafe || is_unsafe;
            prog.fns.push(f);
            return Ok(());
        }
        if self.at_kw("fn") {
            let mut f = self.parse_fn()?;
            f.is_unsafe = f.is_unsafe || is_unsafe;
            f.is_async = f.is_async || is_async;
            f.is_inline = f.is_inline || is_inline;
            prog.fns.push(f);
            return Ok(());
        }
        Err(self.err(format!(
            "expected item (fn/struct/enum/trait/impl/use/...), found `{}`",
            self.peek().raw
        )))
    }

    fn capture_group(&mut self) -> Result<Vec<Token>, Diag> {
        let (open, close) = if self.at_sym("{") {
            ("{", "}")
        } else if self.at_sym("(") {
            ("(", ")")
        } else if self.at_sym("[") {
            ("[", "]")
        } else {
            return Err(self.err("expected macro body group"));
        };
        self.bump();
        let mut depth = 1usize;
        let mut out = Vec::new();
        while depth > 0 {
            let t = self.peek().clone();
            match &t.tok {
                Tok::Eof => return Err(self.err("unterminated macro body")),
                Tok::Sym(s) if s == open => {
                    depth += 1;
                    out.push(t);
                    self.bump();
                }
                Tok::Sym(s) if s == close => {
                    depth -= 1;
                    if depth > 0 {
                        out.push(t);
                    }
                    self.bump();
                }
                _ => {
                    out.push(t);
                    self.bump();
                }
            }
        }
        Ok(out)
    }

    fn parse_generics(&mut self) -> Result<Vec<String>, Diag> {
        let mut names = Vec::new();
        if !self.at_sym("<") {
            return Ok(names);
        }
        // Heuristic: generics only if followed by ident/lifetime then , > or :
        let save = self.pos;
        self.bump();
        loop {
            if matches!(&self.peek().tok, Tok::Sym(s) if s.starts_with('\'')) {
                self.bump();
            } else if self.at_kw("const") {
                self.bump();
                names.push(self.ident()?);
                if self.eat_sym(":") {
                    let _ = self.parse_type()?;
                }
            } else {
                match self.ident() {
                    Ok(n) => names.push(n),
                    Err(_) => {
                        self.pos = save;
                        return Ok(Vec::new());
                    }
                }
            }
            if self.eat_sym(":") {
                // bounds, possibly with = assoc binding; skip to , or >
                let mut depth = 0i32;
                loop {
                    match &self.peek().tok {
                        Tok::Eof => return Err(self.err("unterminated generics")),
                        Tok::Sym(s) if s == "<" => depth += 1,
                        Tok::Sym(s) if s == ">" => {
                            if depth == 0 {
                                break;
                            }
                            depth -= 1;
                        }
                        Tok::Sym(s) if s == "," && depth == 0 => break,
                        _ => {}
                    }
                    self.bump();
                }
            }
            if self.eat_sym(",") {
                continue;
            }
            break;
        }
        if !self.eat_sym(">") {
            self.pos = save;
            return Ok(Vec::new());
        }
        Ok(names)
    }

    fn parse_fn(&mut self) -> Result<FnDecl, Diag> {
        self.skip_attributes()?;
        let mut is_unsafe = false;
        let mut is_async = false;
        let mut is_inline = false;
        loop {
            if self.eat_kw("pub") || self.eat_kw("priv") {
                continue;
            }
            if self.eat_kw("inline") {
                is_inline = true;
                continue;
            }
            if self.eat_kw("unsafe") {
                is_unsafe = true;
                continue;
            }
            if self.eat_kw("async") {
                is_async = true;
                continue;
            }
            if self.eat_kw("const") {
                continue;
            }
            break;
        }
        let line = self.peek().line;
        if !self.eat_kw("fn") {
            return Err(self.err(format!("expected `fn`, found `{}`", self.peek().raw)));
        }
        let name = self.ident()?;
        let generics = self.parse_generics()?;
        self.expect_sym("(")?;
        let mut params = Vec::new();
        while !self.at_sym(")") {
            self.skip_attributes()?;
            // self receivers
            if self.at_sym("&") {
                let save = self.pos;
                self.bump();
                if matches!(&self.peek().tok, Tok::Sym(s) if s.starts_with('\'')) {
                    self.bump();
                }
                let mutable = self.eat_kw("mut");
                if self.eat_kw("self") {
                    params.push(Param {
                        name: "self".to_string(),
                        ty: Type::Unknown,
                        mutable: false,
                        is_self: true,
                        self_ref: Some(mutable),
                    });
                    if !self.eat_sym(",") {
                        break;
                    }
                    continue;
                }
                self.pos = save;
            }
            if self.at_kw("self") {
                self.bump();
                params.push(Param {
                    name: "self".to_string(),
                    ty: Type::Unknown,
                    mutable: false,
                    is_self: true,
                    self_ref: None,
                });
                if !self.eat_sym(",") {
                    break;
                }
                continue;
            }
            let mutable = self.eat_kw("mut");
            let pname = self.binding_name()?;
            self.expect_sym(":")?;
            let ty = self.parse_type()?;
            params.push(Param {
                name: pname,
                ty,
                mutable,
                is_self: false,
                self_ref: None,
            });
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        let ret = if self.eat_sym("->") {
            self.parse_type()?
        } else {
            Type::Unit
        };
        if self.eat_kw("where") {
            // skip where clause up to body or ;
            let mut depth = 0i32;
            loop {
                match &self.peek().tok {
                    Tok::Eof => return Err(self.err("unterminated where clause")),
                    Tok::Sym(s) if s == "<" => depth += 1,
                    Tok::Sym(s) if s == ">" => depth -= 1,
                    Tok::Sym(s) if (s == "{" || s == ";") && depth <= 0 => break,
                    _ => {}
                }
                self.bump();
            }
        }
        let body = if self.eat_sym(";") {
            None
        } else {
            Some(self.parse_block()?)
        };
        Ok(FnDecl {
            name,
            generics,
            params,
            ret,
            body,
            is_unsafe,
            is_async,
            is_inline,
            line,
        })
    }

    pub fn parse_type(&mut self) -> Result<Type, Diag> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.err("type nested too deeply"));
        }
        let result = self.parse_type_inner();
        self.depth -= 1;
        result
    }

    fn parse_type_inner(&mut self) -> Result<Type, Diag> {
        if self.eat_sym("&") {
            if matches!(&self.peek().tok, Tok::Sym(s) if s.starts_with('\'')) {
                self.bump();
            }
            let mutable = self.eat_kw("mut");
            if self.eat_sym("[") {
                let elem = self.parse_type()?;
                self.expect_sym("]")?;
                return Ok(Type::Slice(Box::new(elem), mutable));
            }
            let inner = self.parse_type()?;
            return Ok(Type::Ref(Box::new(inner), mutable));
        }
        if self.eat_sym("*") {
            let mutable = if self.eat_kw("mut") {
                true
            } else if self.eat_kw("const") {
                false
            } else {
                return Err(self.err("raw pointer needs `*mut T` or `*const T`"));
            };
            let inner = self.parse_type()?;
            return Ok(Type::Ptr(Box::new(inner), mutable));
        }
        if self.eat_sym("[") {
            let elem = self.parse_type()?;
            let n = if self.eat_sym(";") {
                match self.bump().tok {
                    Tok::Int(v) => Some(v),
                    _ => None,
                }
            } else {
                None
            };
            self.expect_sym("]")?;
            return Ok(Type::Array(Box::new(elem), n));
        }
        if self.eat_sym("(") {
            if self.eat_sym(")") {
                return Ok(Type::Unit);
            }
            let mut ts = vec![self.parse_type()?];
            while self.eat_sym(",") {
                if self.at_sym(")") {
                    break;
                }
                ts.push(self.parse_type()?);
            }
            self.expect_sym(")")?;
            if ts.len() == 1 {
                return Ok(ts.into_iter().next().unwrap());
            }
            return Ok(Type::Tuple(ts));
        }
        if self.eat_kw("dyn") {
            let name = self.ident()?;
            return Ok(Type::Dyn(name));
        }
        if self.at_kw("fn") {
            self.bump();
            self.expect_sym("(")?;
            let mut ps = Vec::new();
            while !self.at_sym(")") {
                ps.push(self.parse_type()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            let ret = if self.eat_sym("->") {
                self.parse_type()?
            } else {
                Type::Unit
            };
            return Ok(Type::Fn(ps, Box::new(ret)));
        }
        // named / path type, possibly Self::Assoc
        let mut name = self.ident()?;
        while self.at_sym("::") {
            // could be turbofish-ish generic args after ::
            if matches!(&self.peek2().tok, Tok::Sym(s) if s == "<") {
                break;
            }
            self.bump();
            let part = self.ident()?;
            name = format!("{name}::{part}");
        }
        let mut args = Vec::new();
        if self.at_sym("<") {
            let save = self.pos;
            self.bump();
            let mut ok = true;
            loop {
                if matches!(&self.peek().tok, Tok::Sym(s) if s.starts_with('\'')) {
                    self.bump();
                } else {
                    match self.parse_type() {
                        Ok(t) => args.push(t),
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if self.eat_sym(",") {
                    continue;
                }
                break;
            }
            if ok && self.eat_sym(">") {
                // generic args parsed
            } else {
                self.pos = save;
                args.clear();
            }
        }
        Ok(Type::Named(name, args))
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, Diag> {
        self.expect_sym("{")?;
        let mut stmts = Vec::new();
        while !self.at_sym("}") {
            if matches!(self.peek().tok, Tok::Eof) {
                return Err(self.err("unterminated block"));
            }
            stmts.push(self.parse_stmt()?);
        }
        self.expect_sym("}")?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, Diag> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return Err(self.err("statement nested too deeply"));
        }
        let result = self.parse_stmt_inner();
        self.depth -= 1;
        result
    }

    fn parse_stmt_inner(&mut self) -> Result<Stmt, Diag> {
        let line = self.peek().line;
        self.skip_attributes()?;
        if self.at_kw("let") {
            self.bump();
            let pat = self.parse_pattern()?;
            let ty = if self.eat_sym(":") {
                Some(self.parse_type()?)
            } else {
                None
            };
            let init = if self.eat_sym("=") {
                Some(self.parse_expr()?)
            } else {
                None
            };
            let else_block = if self.eat_kw("else") {
                Some(self.parse_block()?)
            } else {
                None
            };
            self.expect_sym(";")?;
            return Ok(Stmt::Let {
                pat,
                ty,
                init,
                else_block,
                line,
            });
        }
        if self.at_kw("return") {
            self.bump();
            if self.eat_sym(";") {
                return Ok(Stmt::Return(None, line));
            }
            let e = self.parse_expr()?;
            self.expect_sym(";")?;
            return Ok(Stmt::Return(Some(e), line));
        }
        if self.eat_kw("break") {
            self.expect_sym(";")?;
            return Ok(Stmt::Break);
        }
        if self.eat_kw("continue") {
            self.expect_sym(";")?;
            return Ok(Stmt::Continue);
        }
        if self.eat_kw("defer") {
            let e = self.parse_expr()?;
            self.expect_sym(";")?;
            return Ok(Stmt::Defer(e));
        }
        if self.at_sym("{") {
            return Ok(Stmt::Block(self.parse_block()?));
        }
        // use inside a block (e.g. macro-expanded): record and skip
        if self.at_kw("use") || self.at_kw("mod") {
            self.bump();
            let mut path = vec![self.ident()?];
            while self.eat_sym("::") {
                if self.eat_sym("*") {
                    path.push("*".to_string());
                    break;
                }
                path.push(self.ident()?);
            }
            if self.eat_kw("as") {
                let _ = self.ident()?;
            }
            self.expect_sym(";")?;
            let _ = path;
            return Ok(Stmt::Expr(Expr::Unit));
        }
        let expr = self.parse_expr()?;
        // assignment?
        for op in ["=", "+=", "-=", "*=", "/=", "%="] {
            if self.at_sym(op) {
                self.bump();
                let value = self.parse_expr()?;
                self.expect_sym(";")?;
                return Ok(Stmt::Assign {
                    target: expr,
                    op: op.to_string(),
                    value,
                    line,
                });
            }
        }
        // block-like expressions need no semicolon
        let block_like = matches!(
            expr,
            Expr::If { .. }
                | Expr::While { .. }
                | Expr::For { .. }
                | Expr::Match { .. }
                | Expr::Block(_)
                | Expr::Unsafe(_)
        );
        if block_like {
            self.eat_sym(";");
        } else {
            self.expect_sym(";")?;
        }
        Ok(Stmt::Expr(expr))
    }

    fn parse_pattern(&mut self) -> Result<Pattern, Diag> {
        if self.eat_sym("_") || self.at_kw("_") {
            self.bump();
            return Ok(Pattern::Wildcard);
        }
        if self.eat_sym("(") {
            let mut ps = Vec::new();
            while !self.at_sym(")") {
                ps.push(self.parse_pattern()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            if ps.len() == 1 {
                return Ok(ps.into_iter().next().unwrap());
            }
            return Ok(Pattern::Tuple(ps));
        }
        // literal patterns
        match &self.peek().tok {
            Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Char(_) => {
                let e = self.parse_primary()?;
                return Ok(Pattern::Literal(e));
            }
            Tok::Sym(s) if s == "-" => {
                let e = self.parse_unary()?;
                return Ok(Pattern::Literal(e));
            }
            _ => {}
        }
        if self.at_kw("true") || self.at_kw("false") {
            let name = self.ident()?;
            return Ok(Pattern::Literal(Expr::Bool(name == "true")));
        }
        let mutable = self.eat_kw("mut");
        if mutable && self.at_sym("(") {
            return self.parse_pattern();
        }
        let name = self.binding_name()?;
        // path constructor Enum::Variant(...)
        let mut full = name;
        while self.at_sym("::") {
            self.bump();
            let part = self.ident()?;
            full = format!("{full}::{part}");
        }
        if self.eat_sym("(") {
            let mut ps = Vec::new();
            while !self.at_sym(")") {
                ps.push(self.parse_pattern()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            return Ok(Pattern::Ctor(full, ps));
        }
        if full == "None" {
            return Ok(Pattern::Ctor(full, Vec::new()));
        }
        if full.contains("::") {
            return Ok(Pattern::Ctor(full, Vec::new()));
        }
        // Capitalised bare names are enum variants (Stop, Wait, On);
        // lowercase names bind. (Phase 1 convention, matches corpus
        // and Pirbaba style; a capitalised binding name would need
        // a type annotation in the product language too.)
        if full.chars().next().is_some_and(|c| c.is_uppercase()) {
            return Ok(Pattern::Ctor(full, Vec::new()));
        }
        Ok(Pattern::Binding(full, mutable))
    }

    pub fn parse_expr(&mut self) -> Result<Expr, Diag> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return Err(self.err("expression nested too deeply"));
        }
        let result = self.parse_range();
        self.depth -= 1;
        result
    }

    fn parse_range(&mut self) -> Result<Expr, Diag> {
        let lhs = self.parse_binary(0)?;
        if self.at_sym("..") || self.at_sym("..=") {
            let incl = self.at_sym("..=");
            self.bump();
            let rhs = self.parse_binary(0)?;
            return Ok(Expr::Range(Box::new(lhs), Box::new(rhs), incl));
        }
        Ok(lhs)
    }

    fn binary_op(&self) -> Option<(&'static str, u8)> {
        let s = match &self.peek().tok {
            Tok::Sym(s) => s.as_str(),
            _ => return None,
        };
        Some(match s {
            "||" => ("||", 1),
            "&&" => ("&&", 2),
            "==" => ("==", 3),
            "!=" => ("!=", 3),
            "<" => ("<", 3),
            "<=" => ("<=", 3),
            ">" => (">", 3),
            ">=" => (">=", 3),
            "|" => ("|", 4),
            "^" => ("^", 5),
            "&" => ("&", 6),
            "<<" => ("<<", 7),
            ">>" => (">>", 7),
            "+" => ("+", 8),
            "-" => ("-", 8),
            "*" => ("*", 9),
            "/" => ("/", 9),
            "%" => ("%", 9),
            _ => return None,
        })
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<Expr, Diag> {
        let mut lhs = self.parse_unary()?;
        while let Some((op, prec)) = self.binary_op() {
            if prec < min_prec {
                break;
            }
            // `<` after a name may be turbofish/generics already handled in primary
            self.bump();
            let rhs = self.parse_binary(prec + 1)?;
            lhs = Expr::Binary(op.to_string(), Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, Diag> {
        if self.at_sym("-") || self.at_sym("!") {
            let op = self.bump().raw;
            let x = self.parse_unary()?;
            return Ok(Expr::Unary(op, Box::new(x)));
        }
        if self.at_sym("*") {
            self.bump();
            let x = self.parse_unary()?;
            return Ok(Expr::Unary("*".to_string(), Box::new(x)));
        }
        if self.at_sym("&") {
            self.bump();
            if matches!(&self.peek().tok, Tok::Sym(s) if s.starts_with('\'')) {
                self.bump();
            }
            let mutable = self.eat_kw("mut");
            let x = self.parse_unary()?;
            return Ok(Expr::Ref(Box::new(x), mutable));
        }
        if self.at_kw("await") {
            // `await` is contextual (LANGUAGE.md R23): a local named
            // `await` wins in expression position. The parser has no
            // scope table, so it uses the following token: an operator
            // or terminator after `await` means it is the variable
            // (`await + 2`, `await;`), anything else starts the awaited
            // operand (`await fut`, `await ready_task(1)`). Known limit:
            // `await -x` parses as the variable minus x.
            let next_is_operator = matches!(
                &self.peek2().tok,
                Tok::Sym(s) if matches!(
                    s.as_str(),
                    "+" | "-" | "*" | "/" | "%" | "==" | "!=" | "<" | "<=" | ">"
                        | ">=" | "&&" | "||" | "&" | "|" | "^" | "<<" | ">>" | ";"
                        | "," | ")" | "]" | "}" | "=" | "+=" | "-=" | "*=" | "/="
                        | "%=" | "." | "?" | ".." | "..=" | "=>"
                )
            ) || matches!(self.peek2().tok, Tok::Eof);
            if !next_is_operator {
                self.bump();
                let x = self.parse_unary()?;
                return Ok(Expr::Unary("await".to_string(), Box::new(x)));
            }
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, Diag> {
        let mut e = self.parse_primary()?;
        loop {
            if self.at_sym("(") {
                self.bump();
                let mut args = Vec::new();
                while !self.at_sym(")") {
                    args.push(self.parse_expr()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(")")?;
                e = Expr::Call(Box::new(e), args);
                continue;
            }
            if self.at_sym(".") {
                // field / method / tuple lane; not `..`
                if matches!(&self.peek2().tok, Tok::Sym(s) if s == ".") {
                    break;
                }
                self.bump();
                // tuple lane .0
                if let Tok::Int(n) = self.peek().tok {
                    self.bump();
                    e = Expr::Field(Box::new(e), n.to_string());
                    continue;
                }
                let name = self.ident()?;
                // turbofish method s.pick::<bool>(x)
                if self.at_sym("::") {
                    let save = self.pos;
                    self.bump();
                    if self.at_sym("<") {
                        self.bump();
                        let mut depth = 1i32;
                        while depth > 0 {
                            match &self.peek().tok {
                                Tok::Eof => return Err(self.err("unterminated turbofish")),
                                Tok::Sym(s) if s == "<" => depth += 1,
                                Tok::Sym(s) if s == ">" => depth -= 1,
                                _ => {}
                            }
                            self.bump();
                        }
                    } else {
                        self.pos = save;
                    }
                }
                if self.at_sym("(") {
                    self.bump();
                    let mut args = Vec::new();
                    while !self.at_sym(")") {
                        args.push(self.parse_expr()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(")")?;
                    e = Expr::Method(Box::new(e), name, args);
                } else {
                    e = Expr::Field(Box::new(e), name);
                }
                continue;
            }
            if self.at_sym("[") {
                self.bump();
                let idx = self.parse_expr()?;
                self.expect_sym("]")?;
                e = Expr::Index(Box::new(e), Box::new(idx));
                continue;
            }
            if self.eat_sym("?") {
                e = Expr::Try(Box::new(e));
                continue;
            }
            break;
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<Expr, Diag> {
        let t = self.peek().clone();
        match &t.tok {
            Tok::Int(v) => {
                let v = *v;
                self.bump();
                Ok(Expr::Int(v))
            }
            Tok::Float(v) => {
                let v = *v;
                self.bump();
                Ok(Expr::Float(v))
            }
            Tok::Str(s) => {
                let s = s.clone();
                self.bump();
                Ok(Expr::Str(s))
            }
            Tok::Char(c) => {
                let c = *c;
                self.bump();
                Ok(Expr::Char(c))
            }
            Tok::Sym(s) if s == "(" => {
                self.bump();
                if self.eat_sym(")") {
                    return Ok(Expr::Unit);
                }
                let first = self.parse_expr()?;
                if self.eat_sym(",") {
                    let mut es = vec![first];
                    while !self.at_sym(")") {
                        es.push(self.parse_expr()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(")")?;
                    return Ok(Expr::TupleLit(es));
                }
                self.expect_sym(")")?;
                Ok(first)
            }
            Tok::Sym(s) if s == "[" => {
                self.bump();
                if self.eat_sym("]") {
                    return Ok(Expr::ArrayLit(Vec::new()));
                }
                let first = self.parse_expr()?;
                if self.eat_sym(";") {
                    let n = match self.bump().tok {
                        Tok::Int(v) => v,
                        _ => return Err(self.err("array repeat count must be an integer")),
                    };
                    self.expect_sym("]")?;
                    return Ok(Expr::ArrayRepeat(Box::new(first), n));
                }
                let mut es = vec![first];
                while self.eat_sym(",") {
                    if self.at_sym("]") {
                        break;
                    }
                    es.push(self.parse_expr()?);
                }
                self.expect_sym("]")?;
                Ok(Expr::ArrayLit(es))
            }
            Tok::Sym(s) if s == "{" => Ok(Expr::Block(self.parse_block()?)),
            Tok::Sym(s) if s == "|" => self.parse_closure(),
            Tok::Ident(name) => {
                let name = name.clone();
                match name.as_str() {
                    "true" => {
                        self.bump();
                        Ok(Expr::Bool(true))
                    }
                    "false" => {
                        self.bump();
                        Ok(Expr::Bool(false))
                    }
                    "if" => self.parse_if(),
                    "while" => {
                        self.bump();
                        let cond = self.parse_expr()?;
                        let body = self.parse_block()?;
                        Ok(Expr::While {
                            cond: Box::new(cond),
                            body,
                        })
                    }
                    "loop" => {
                        self.bump();
                        let body = self.parse_block()?;
                        Ok(Expr::While {
                            cond: Box::new(Expr::Bool(true)),
                            body,
                        })
                    }
                    "for" => {
                        self.bump();
                        let var = self.binding_name()?;
                        if !self.eat_kw("in") {
                            return Err(self.err("expected `in` in for loop"));
                        }
                        let iter = self.parse_expr()?;
                        let body = self.parse_block()?;
                        Ok(Expr::For {
                            var,
                            iter: Box::new(iter),
                            body,
                        })
                    }
                    "match" => self.parse_match(),
                    "unsafe" => {
                        self.bump();
                        Ok(Expr::Unsafe(self.parse_block()?))
                    }
                    "move" => {
                        // move closure
                        if matches!(&self.peek2().tok, Tok::Sym(s) if s == "|") {
                            self.bump();
                            self.parse_closure()
                        } else {
                            self.bump();
                            Ok(Expr::Name(name))
                        }
                    }
                    _ => {
                        self.bump();
                        // macro invocation name!(...) / name!{...} / name![...]
                        if self.at_sym("!")
                            && matches!(&self.peek2().tok, Tok::Sym(s) if s == "(" || s == "{" || s == "[")
                        {
                            self.bump();
                            let body = self.capture_group()?;
                            return Ok(Expr::MacroCall(name, body));
                        }
                        // cast::<T>(x) and other turbofish name::<T>(x)
                        if name == "cast" && self.at_sym("::") {
                            self.bump();
                            self.expect_sym("<")?;
                            let ty = self.parse_type()?;
                            self.expect_sym(">")?;
                            self.expect_sym("(")?;
                            let x = self.parse_expr()?;
                            self.expect_sym(")")?;
                            return Ok(Expr::Cast(ty, Box::new(x)));
                        }
                        let mut path = vec![name];
                        while self.at_sym("::") {
                            if matches!(&self.peek2().tok, Tok::Sym(s) if s == "<") {
                                // turbofish: skip type args
                                self.bump();
                                self.bump();
                                let mut depth = 1i32;
                                while depth > 0 {
                                    match &self.peek().tok {
                                        Tok::Eof => return Err(self.err("unterminated turbofish")),
                                        Tok::Sym(s) if s == "<" => depth += 1,
                                        Tok::Sym(s) if s == ">" => depth -= 1,
                                        _ => {}
                                    }
                                    self.bump();
                                }
                                break;
                            }
                            self.bump();
                            path.push(self.ident()?);
                        }
                        // struct literal Name { f: v } / alias::Name { f: v }
                        // — capitalised last segment and `{ ident :`
                        // lookahead, to avoid eating blocks
                        if path
                            .last()
                            .and_then(|n| n.chars().next())
                            .is_some_and(|c| c.is_uppercase() || (c as u32) >= 128)
                            && self.at_sym("{")
                            && self.struct_lit_ahead()
                        {
                            self.bump();
                            let mut fields = Vec::new();
                            while !self.at_sym("}") {
                                let fname = self.ident()?;
                                self.expect_sym(":")?;
                                let value = self.parse_expr()?;
                                fields.push((fname, value));
                                if !self.eat_sym(",") {
                                    break;
                                }
                            }
                            self.expect_sym("}")?;
                            let struct_name = path.last().cloned().unwrap_or_default();
                            return Ok(Expr::StructLit(struct_name, fields));
                        }
                        if path.len() == 1 {
                            Ok(Expr::Name(path.into_iter().next().unwrap()))
                        } else {
                            Ok(Expr::Path(path))
                        }
                    }
                }
            }
            _ => Err(self.err(format!("expected expression, found `{}`", t.raw))),
        }
    }

    fn struct_lit_ahead(&self) -> bool {
        // current token is `{`; struct literal if next is ident then `:`
        let a = &self.toks[usize::min(self.pos + 1, self.toks.len() - 1)];
        let b = &self.toks[usize::min(self.pos + 2, self.toks.len() - 1)];
        matches!(&a.tok, Tok::Ident(_)) && matches!(&b.tok, Tok::Sym(s) if s == ":")
            || matches!(&a.tok, Tok::Sym(s) if s == "}")
    }

    fn parse_if(&mut self) -> Result<Expr, Diag> {
        self.bump(); // if
                     // if let pat = expr
        let cond = if self.at_kw("let") {
            self.bump();
            let pat = self.parse_pattern()?;
            self.expect_sym("=")?;
            let scrut = self.parse_expr()?;
            // desugar: match scrut { pat => true, _ => false } is wrong for
            // bindings; Phase 1 treats if-let as match with binding support
            // via a synthetic Match in checker/interp is complex, so encode
            // as Match returning bool and reject bindings at check time if
            // used. Simpler: build Match with arms handled by caller shape.
            Expr::Match {
                scrut: Box::new(scrut),
                arms: vec![
                    (pat, None, vec![Stmt::Expr(Expr::Bool(true))]),
                    (Pattern::Wildcard, None, vec![Stmt::Expr(Expr::Bool(false))]),
                ],
            }
        } else {
            self.parse_expr()?
        };
        let then = self.parse_block()?;
        let els = if self.eat_kw("else") {
            if self.at_kw("if") {
                Some(vec![Stmt::Expr(self.parse_if()?)])
            } else {
                Some(self.parse_block()?)
            }
        } else {
            None
        };
        Ok(Expr::If {
            cond: Box::new(cond),
            then,
            els,
        })
    }

    fn parse_match(&mut self) -> Result<Expr, Diag> {
        self.bump(); // match
        let scrut = self.parse_expr()?;
        self.expect_sym("{")?;
        let mut arms = Vec::new();
        while !self.at_sym("}") {
            let pat = self.parse_pattern()?;
            // or-patterns: keep first, parse rest
            while self.eat_sym("|") {
                let _ = self.parse_pattern()?;
            }
            let guard = if self.eat_kw("if") {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect_sym("=>")?;
            let body = if self.at_sym("{") {
                self.parse_block()?
            } else {
                vec![Stmt::Expr(self.parse_expr()?)]
            };
            arms.push((pat, guard, body));
            self.eat_sym(",");
        }
        self.expect_sym("}")?;
        Ok(Expr::Match {
            scrut: Box::new(scrut),
            arms,
        })
    }

    fn parse_closure(&mut self) -> Result<Expr, Diag> {
        self.expect_sym("|")?;
        let mut params = Vec::new();
        while !self.at_sym("|") {
            let mutable = self.eat_kw("mut");
            let name = self.binding_name()?;
            let ty = if self.eat_sym(":") {
                self.parse_type()?
            } else {
                Type::Unknown
            };
            params.push(Param {
                name,
                ty,
                mutable,
                is_self: false,
                self_ref: None,
            });
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym("|")?;
        let ret = if self.eat_sym("->") {
            self.parse_type()?
        } else {
            Type::Unknown
        };
        let body = if self.at_sym("{") {
            self.parse_block()?
        } else {
            vec![Stmt::Expr(self.parse_expr()?)]
        };
        Ok(Expr::Closure { params, ret, body })
    }
}

fn base_name(ty: &Type) -> String {
    match ty {
        Type::Named(n, _) => n.clone(),
        Type::Ref(t, _) => base_name(t),
        other => other.name(),
    }
}

thread_local! {
    /// Macro definitions captured during parsing (name -> body tokens).
    /// Phase 1 supports the simple `() => { ... }` rule shape only.
    pub static MACRO_DEFS: std::cell::RefCell<std::collections::HashMap<String, Vec<Token>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Expand a simple macro invocation body into statements, if the macro
/// definition has the `() => { stmts }` shape. Returns None otherwise.
pub fn expand_macro(name: &str) -> Option<Vec<Stmt>> {
    let body = MACRO_DEFS.with(|d| d.borrow().get(name).cloned())?;
    // find `=>` then a `{ ... }` group
    let mut i = 0;
    while i + 1 < body.len() {
        if matches!(&body[i].tok, Tok::Sym(s) if s == "=>") {
            break;
        }
        i += 1;
    }
    if i + 1 >= body.len() {
        return None;
    }
    let rest = &body[i + 1..];
    if !matches!(&rest[0].tok, Tok::Sym(s) if s == "{") {
        return None;
    }
    let mut toks: Vec<Token> = rest[1..].to_vec();
    // strip trailing closing brace of the group if present at depth 0
    let mut depth = 0i32;
    let mut cut = toks.len();
    for (idx, t) in toks.iter().enumerate() {
        match &t.tok {
            Tok::Sym(s) if s == "{" => depth += 1,
            Tok::Sym(s) if s == "}" => {
                if depth == 0 {
                    cut = idx;
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    toks.truncate(cut);
    toks.push(Token {
        tok: Tok::Eof,
        raw: String::new(),
        line: 0,
        col: 0,
    });
    let mut p = Parser::new(toks);
    let mut stmts = Vec::new();
    while !matches!(p.peek().tok, Tok::Eof) {
        match p.parse_stmt() {
            Ok(s) => stmts.push(s),
            Err(_) => return None,
        }
    }
    Some(stmts)
}

pub fn parse_source(src: &str) -> Result<Program, Diag> {
    MACRO_DEFS.with(|d| d.borrow_mut().clear());
    let toks = crate::lexer::lex(src)?;
    Parser::new(toks).parse_program()
}

/// Parse one file of a multi-file splice without clearing macro
/// definitions captured from files parsed earlier in the splice.
/// The module loader clears once, then parses entry + imports.
pub fn parse_source_in_splice(src: &str) -> Result<Program, Diag> {
    let toks = crate::lexer::lex(src)?;
    Parser::new(toks).parse_program()
}

/// Clear macro definitions captured by earlier parses.
pub fn clear_macro_defs() {
    MACRO_DEFS.with(|d| d.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fib_en_and_banglish() {
        let en = "fn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }
                  fn main() -> i64 { return fib(10); }";
        let prog = parse_source(en).unwrap();
        assert_eq!(prog.fns.len(), 2);
        let bl = "kaj mul() -> songkhya { dhoro bodlano s: songkhya = 0; jotokkhon s < 3 { s = s + 1; } ferot s; }";
        let prog = parse_source(bl).unwrap();
        assert_eq!(prog.fns[0].name, "main");
    }

    #[test]
    fn malformed_inputs_diag_not_panic() {
        for src in [
            "",
            "fn",
            "fn main( {",
            "fn main() -> i64 { let x = ; }",
            "struct {",
            "fn main() -> i64 { match x { } }",
            "fn main() -> i64 { return ((((((((((1; }",
            "@@@",
            "fn main() -> i64 { let let: i64 = 1; return 0; }",
        ] {
            let _ = parse_source(src); // must not panic; Ok or Err both fine here
        }
        assert!(parse_source("fn main() -> i64 { let let: i64 = 1; return 0; }").is_err());
    }

    #[test]
    fn parses_async_dyn_and_use_alias_trilingual() {
        let en = "async fn f(x: i64) -> i64 { let y: i64 = await ready_task(x); return y; }
                  trait Shape: Named { type Item; fn area(&self) -> i64; }
                  fn g(d: &mut dyn Shape) -> i64 { return d.area(); }
                  use helper as h;
                  use helper::item as renamed;
                  fn main() -> i64 { return block_on(f(1)); }";
        let prog = parse_source(en).unwrap();
        assert!(prog.fns[0].is_async);
        assert_eq!(prog.traits[0].supertraits, vec!["Named".to_string()]);
        assert_eq!(prog.traits[0].assoc_types, vec!["Item".to_string()]);
        assert_eq!(prog.uses.len(), 2);
        assert_eq!(prog.uses[0].alias.as_deref(), Some("h"));
        assert_eq!(
            prog.uses[1].path,
            vec!["helper".to_string(), "item".to_string()]
        );
        let bl = "ekshathe kaj f(x: songkhya) -> songkhya { dhoro y: songkhya = opekkha prostut(x); ferot y; }
                  kaj mul() -> songkhya { ferot chaliye_dao(f(1)); }";
        let prog = parse_source(bl).unwrap();
        assert!(prog.fns[0].is_async);
        assert_eq!(prog.fns[1].name, "main");
        let bn = "একসাথে কাজ f(x: সংখ্যা) -> সংখ্যা { ধরো y: সংখ্যা = অপেক্ষা প্রস্তুত(x); ফেরত y; }
                  কাজ মূল() -> সংখ্যা { ফেরত চালিয়ে_দাও(f(১)); }";
        let prog = parse_source(bn).unwrap();
        assert!(prog.fns[0].is_async);
    }

    #[test]
    fn await_as_local_name_still_parses() {
        let src = "fn main() -> i64 { let mut await: i64 = 40; await = await + 2; return await; }";
        assert!(parse_source(src).is_ok());
        for src in [
            "async fn",
            "async fn f( -> i64 { }",
            "fn main() -> i64 { return await; }",
            "fn g(d: &dyn) -> i64 { return 0; }",
            "use ;",
            "use helper as;",
            "trait T: { }",
        ] {
            let _ = parse_source(src); // diag, never panic
        }
    }
}
