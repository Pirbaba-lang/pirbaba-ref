//! AST for the Phase 1 core subset of Pirbaba.

#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Named(String, Vec<Type>),
    Ref(Box<Type>, bool), // pointee, mutable
    Slice(Box<Type>, bool),
    Array(Box<Type>, Option<i64>),
    Tuple(Vec<Type>),
    Fn(Vec<Type>, Box<Type>),
    Dyn(String),
    Ptr(Box<Type>, bool),
    Unit,
    Unknown,
}

impl Type {
    pub fn name(&self) -> String {
        match self {
            Type::Named(n, args) => {
                if args.is_empty() {
                    n.clone()
                } else {
                    let inner: Vec<String> = args.iter().map(|a| a.name()).collect();
                    format!("{n}<{}>", inner.join(", "))
                }
            }
            Type::Ref(t, m) => format!("&{}{}", if *m { "mut " } else { "" }, t.name()),
            Type::Slice(t, m) => format!("&{}[{}]", if *m { "mut " } else { "" }, t.name()),
            Type::Array(t, n) => match n {
                Some(n) => format!("[{}; {n}]", t.name()),
                None => format!("[{}]", t.name()),
            },
            Type::Tuple(ts) => {
                let inner: Vec<String> = ts.iter().map(|t| t.name()).collect();
                format!("({})", inner.join(", "))
            }
            Type::Fn(ps, r) => {
                let inner: Vec<String> = ps.iter().map(|t| t.name()).collect();
                format!("fn({}) -> {}", inner.join(", "), r.name())
            }
            Type::Dyn(n) => format!("dyn {n}"),
            Type::Ptr(t, m) => format!("*{} {}", if *m { "mut" } else { "const" }, t.name()),
            Type::Unit => "()".to_string(),
            Type::Unknown => "?".to_string(),
        }
    }

    pub fn is_copy(&self) -> bool {
        match self {
            Type::Named(n, _) => matches!(
                n.as_str(),
                "i64"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "usize"
                    | "isize"
                    | "f64"
                    | "f32"
                    | "bool"
                    | "char"
            ),
            Type::Ref(_, m) => !*m,
            Type::Slice(_, m) => !*m,
            Type::Ptr(_, _) => true,
            Type::Unit => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub is_self: bool,
    pub self_ref: Option<bool>, // Some(mutable) for &self / &mut self
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub name: String,
    pub generics: Vec<String>,
    pub params: Vec<Param>,
    pub ret: Type,
    pub body: Option<Vec<Stmt>>,
    pub is_unsafe: bool,
    pub is_async: bool,
    pub is_inline: bool,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub name: String,
    pub generics: Vec<String>,
    pub fields: Vec<(String, Type)>,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: String,
    pub generics: Vec<String>,
    pub variants: Vec<(String, Option<Type>)>,
}

#[derive(Debug, Clone)]
pub struct TraitDecl {
    pub name: String,
    pub supertraits: Vec<String>,
    pub assoc_types: Vec<String>,
    pub methods: Vec<FnDecl>,
}

/// One `use`/`mod` splice import as written (LANGUAGE.md section 6).
#[derive(Debug, Clone)]
pub struct UseDecl {
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub is_mod: bool,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct ImplDecl {
    pub trait_name: Option<String>,
    pub type_name: String,
    pub methods: Vec<FnDecl>,
}

#[derive(Debug, Clone, Default)]
pub struct Program {
    pub fns: Vec<FnDecl>,
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub traits: Vec<TraitDecl>,
    pub impls: Vec<ImplDecl>,
    pub consts: Vec<(String, Type, Expr)>,
    pub aliases: Vec<(String, Type)>,
    pub uses: Vec<UseDecl>,
    pub macros: Vec<String>,
    /// Namespace aliases bound by `use helper as h;` after splicing:
    /// (alias, module name). Spliced items keep their global names;
    /// `h::name` resolves to the global `name`, a bare `h` is an error.
    pub namespace_aliases: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub enum Pattern {
    Wildcard,
    Binding(String, bool), // name, mutable
    Literal(Expr),
    Ctor(String, Vec<Pattern>), // Some/Ok/Err/Variant or Enum::Variant (joined with ::)
    Tuple(Vec<Pattern>),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        pat: Pattern,
        ty: Option<Type>,
        init: Option<Expr>,
        else_block: Option<Vec<Stmt>>,
        line: usize,
    },
    Assign {
        target: Expr,
        op: String, // "=", "+=", ...
        value: Expr,
        line: usize,
    },
    Expr(Expr),
    Return(Option<Expr>, usize),
    Break,
    Continue,
    Defer(Expr),
    Block(Vec<Stmt>),
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Char(char),
    Name(String),
    Path(Vec<String>),
    Call(Box<Expr>, Vec<Expr>),
    Method(Box<Expr>, String, Vec<Expr>),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
    Ref(Box<Expr>, bool), // &e / &mut e
    StructLit(String, Vec<(String, Expr)>),
    ArrayLit(Vec<Expr>),
    ArrayRepeat(Box<Expr>, i64),
    TupleLit(Vec<Expr>),
    If {
        cond: Box<Expr>,
        then: Vec<Stmt>,
        els: Option<Vec<Stmt>>,
    },
    While {
        cond: Box<Expr>,
        body: Vec<Stmt>,
    },
    For {
        var: String,
        iter: Box<Expr>,
        body: Vec<Stmt>,
    },
    Range(Box<Expr>, Box<Expr>, bool), // inclusive
    Match {
        scrut: Box<Expr>,
        arms: Vec<(Pattern, Option<Expr>, Vec<Stmt>)>,
    },
    Block(Vec<Stmt>),
    Closure {
        params: Vec<Param>,
        ret: Type,
        body: Vec<Stmt>,
    },
    Cast(Type, Box<Expr>),
    Try(Box<Expr>),
    Unsafe(Vec<Stmt>),
    MacroCall(String, Vec<crate::lexer::Token>),
    Unit,
}

/// Pretty-print a program in canonical (English) Pirbaba.
pub fn pretty(prog: &Program) -> String {
    let mut out = String::new();
    for u in &prog.uses {
        let kw = if u.is_mod { "mod" } else { "use" };
        match &u.alias {
            Some(a) => out.push_str(&format!("{kw} {} as {a};\n", u.path.join("::"))),
            None => out.push_str(&format!("{kw} {};\n", u.path.join("::"))),
        }
    }
    for s in &prog.structs {
        out.push_str(&format!("struct {} {{\n", s.name));
        for (n, t) in &s.fields {
            out.push_str(&format!("    {n}: {},\n", t.name()));
        }
        out.push_str("}\n");
    }
    for e in &prog.enums {
        out.push_str(&format!("enum {} {{\n", e.name));
        for (n, p) in &e.variants {
            match p {
                Some(t) => out.push_str(&format!("    {n}({}),\n", t.name())),
                None => out.push_str(&format!("    {n},\n")),
            }
        }
        out.push_str("}\n");
    }
    for f in &prog.fns {
        out.push_str(&pretty_fn(f, 0));
    }
    for im in &prog.impls {
        match &im.trait_name {
            Some(t) => out.push_str(&format!("impl {t} for {} {{\n", im.type_name)),
            None => out.push_str(&format!("impl {} {{\n", im.type_name)),
        }
        for m in &im.methods {
            out.push_str(&pretty_fn(m, 1));
        }
        out.push_str("}\n");
    }
    out
}

fn pretty_fn(f: &FnDecl, indent: usize) -> String {
    let pad = "    ".repeat(indent);
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            if p.is_self {
                match p.self_ref {
                    Some(true) => "&mut self".to_string(),
                    Some(false) => "&self".to_string(),
                    None => "self".to_string(),
                }
            } else {
                format!(
                    "{}{}: {}",
                    if p.mutable { "mut " } else { "" },
                    p.name,
                    p.ty.name()
                )
            }
        })
        .collect();
    let mut out = format!(
        "{pad}{}fn {}({}) -> {}",
        if f.is_async { "async " } else { "" },
        f.name,
        params.join(", "),
        f.ret.name()
    );
    match &f.body {
        Some(body) => {
            out.push_str(" {\n");
            for s in body {
                out.push_str(&pretty_stmt(s, indent + 1));
            }
            out.push_str(&format!("{pad}}}\n"));
        }
        None => out.push_str(";\n"),
    }
    out
}

fn pretty_stmt(s: &Stmt, indent: usize) -> String {
    let pad = "    ".repeat(indent);
    match s {
        Stmt::Let { pat, ty, init, .. } => {
            let mut out = format!("{pad}let {}", pretty_pat(pat));
            if let Some(t) = ty {
                out.push_str(&format!(": {}", t.name()));
            }
            if let Some(e) = init {
                out.push_str(&format!(" = {}", pretty_expr(e)));
            }
            out.push_str(";\n");
            out
        }
        Stmt::Assign {
            target, op, value, ..
        } => {
            format!(
                "{pad}{} {op} {};\n",
                pretty_expr(target),
                pretty_expr(value)
            )
        }
        Stmt::Expr(e) => format!("{pad}{};\n", pretty_expr(e)),
        Stmt::Return(Some(e), _) => format!("{pad}return {};\n", pretty_expr(e)),
        Stmt::Return(None, _) => format!("{pad}return;\n"),
        Stmt::Break => format!("{pad}break;\n"),
        Stmt::Continue => format!("{pad}continue;\n"),
        Stmt::Defer(e) => format!("{pad}defer {};\n", pretty_expr(e)),
        Stmt::Block(stmts) => {
            let mut out = format!("{pad}{{\n");
            for s in stmts {
                out.push_str(&pretty_stmt(s, indent + 1));
            }
            out.push_str(&format!("{pad}}}\n"));
            out
        }
    }
}

fn pretty_pat(p: &Pattern) -> String {
    match p {
        Pattern::Wildcard => "_".to_string(),
        Pattern::Binding(n, m) => format!("{}{n}", if *m { "mut " } else { "" }),
        Pattern::Literal(e) => pretty_expr(e),
        Pattern::Ctor(n, ps) => {
            let inner: Vec<String> = ps.iter().map(pretty_pat).collect();
            format!("{n}({})", inner.join(", "))
        }
        Pattern::Tuple(ps) => {
            let inner: Vec<String> = ps.iter().map(pretty_pat).collect();
            format!("({})", inner.join(", "))
        }
    }
}

pub fn pretty_expr(e: &Expr) -> String {
    match e {
        Expr::Int(v) => v.to_string(),
        Expr::Float(v) => format!("{v}"),
        Expr::Bool(v) => v.to_string(),
        Expr::Str(s) => format!("{s:?}"),
        Expr::Char(c) => format!("{c:?}"),
        Expr::Name(n) => n.clone(),
        Expr::Path(ps) => ps.join("::"),
        Expr::Call(f, args) => {
            let inner: Vec<String> = args.iter().map(pretty_expr).collect();
            format!("{}({})", pretty_expr(f), inner.join(", "))
        }
        Expr::Method(r, m, args) => {
            let inner: Vec<String> = args.iter().map(pretty_expr).collect();
            format!("{}.{m}({})", pretty_expr(r), inner.join(", "))
        }
        Expr::Field(r, f) => format!("{}.{f}", pretty_expr(r)),
        Expr::Index(r, i) => format!("{}[{}]", pretty_expr(r), pretty_expr(i)),
        Expr::Binary(op, l, r) => format!("({} {op} {})", pretty_expr(l), pretty_expr(r)),
        Expr::Unary(op, x) => format!("{op}{}", pretty_expr(x)),
        Expr::Ref(x, m) => format!("&{}{}", if *m { "mut " } else { "" }, pretty_expr(x)),
        Expr::StructLit(n, fields) => {
            let inner: Vec<String> = fields
                .iter()
                .map(|(f, v)| format!("{f}: {}", pretty_expr(v)))
                .collect();
            format!("{n} {{ {} }}", inner.join(", "))
        }
        Expr::ArrayLit(es) => {
            let inner: Vec<String> = es.iter().map(pretty_expr).collect();
            format!("[{}]", inner.join(", "))
        }
        Expr::ArrayRepeat(v, n) => format!("[{}; {n}]", pretty_expr(v)),
        Expr::TupleLit(es) => {
            let inner: Vec<String> = es.iter().map(pretty_expr).collect();
            format!("({})", inner.join(", "))
        }
        Expr::If { cond, .. } => format!("if {} {{ ... }}", pretty_expr(cond)),
        Expr::While { cond, .. } => format!("while {} {{ ... }}", pretty_expr(cond)),
        Expr::For { var, iter, .. } => format!("for {var} in {} {{ ... }}", pretty_expr(iter)),
        Expr::Range(a, b, incl) => format!(
            "{}{}{}",
            pretty_expr(a),
            if *incl { "..=" } else { ".." },
            pretty_expr(b)
        ),
        Expr::Match { scrut, arms } => {
            format!("match {} {{ {} arms }}", pretty_expr(scrut), arms.len())
        }
        Expr::Block(_) => "{ ... }".to_string(),
        Expr::Closure { params, .. } => format!("|{} params| {{ ... }}", params.len()),
        Expr::Cast(t, x) => format!("cast::<{}>({})", t.name(), pretty_expr(x)),
        Expr::Try(x) => format!("{}?", pretty_expr(x)),
        Expr::Unsafe(_) => "unsafe { ... }".to_string(),
        Expr::MacroCall(n, _) => format!("{n}!(...)"),
        Expr::Unit => "()".to_string(),
    }
}
