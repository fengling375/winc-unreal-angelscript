//! Unified Unreal AngelScript symbol & type database combining:
//! 1. Built-in Unreal AngelScript primitives & core UE types
//! 2. Workspace `.as` modules parsed by `as_parser`
//! 3. Live C++ reflection types pushed from Unreal Editor over TCP 27099 (`DebugDatabase`)

use crate::as_parser::{
    ParsedMethod, ParsedModule, ParsedParam, ParsedProperty, ParsedType, Span, TypeKind,
    parse_module, word_context_at,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct SymbolLocation {
    pub uri: String,
    pub path: String,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct DbMethod {
    pub name: String,
    pub return_type: String,
    pub params: Vec<ParsedParam>,
    pub is_const: bool,
    pub is_event: bool,
    pub is_mixin: bool,
    pub is_ufunction: bool,
    pub doc: Option<String>,
    pub location: Option<SymbolLocation>,
    pub from_unreal: bool,
}

impl DbMethod {
    pub fn signature(&self) -> String {
        let args = self
            .params
            .iter()
            .map(|p| {
                let mut s = if p.name.is_empty() {
                    p.type_name.clone()
                } else {
                    format!("{} {}", p.type_name, p.name)
                };
                if let Some(def) = &p.default_value {
                    s.push_str(" = ");
                    s.push_str(def);
                }
                s
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut sig = format!("{} {}({})", self.return_type, self.name, args);
        if self.is_const {
            sig.push_str(" const");
        }
        sig
    }
}

#[derive(Debug, Clone)]
pub struct DbProperty {
    pub name: String,
    pub type_name: String,
    pub doc: Option<String>,
    pub macro_spec: Option<String>,
    pub location: Option<SymbolLocation>,
    pub from_unreal: bool,
}

#[derive(Debug, Clone)]
pub struct DbType {
    pub name: String,
    pub kind: TypeKind,
    pub super_type: Option<String>,
    pub doc: Option<String>,
    pub location: Option<SymbolLocation>,
    pub from_unreal: bool,
    pub properties: BTreeMap<String, DbProperty>,
    pub methods: BTreeMap<String, DbMethod>,
    pub enum_values: Vec<(String, Option<SymbolLocation>)>,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub name: String,
    pub container: Option<String>,
    pub kind_label: &'static str,
    pub detail: String,
    pub location: Option<SymbolLocation>,
    pub from_unreal: bool,
}

#[derive(Default)]
pub struct TypeDatabase {
    pub modules: HashMap<String, ParsedModule>,
    pub sources: HashMap<String, String>,
    pub script_types: BTreeMap<String, DbType>,
    pub unreal_types: BTreeMap<String, DbType>,
    pub global_functions: BTreeMap<String, DbMethod>,
    pub mixins: Vec<(String, DbMethod)>, // (target_type, method)
    pub global_properties: BTreeMap<String, DbProperty>,
    pub unreal_connected: bool,
}

impl TypeDatabase {
    pub fn new() -> Self {
        let mut db = Self::default();
        db.seed_builtins();
        db
    }

    fn seed_builtins(&mut self) {
        let core_types = [
            ("UObject", None, TypeKind::Class, "Unreal base object class"),
            (
                "AActor",
                Some("UObject"),
                TypeKind::Class,
                "Unreal base placeable actor",
            ),
            (
                "APawn",
                Some("AActor"),
                TypeKind::Class,
                "Possessable actor",
            ),
            (
                "ACharacter",
                Some("APawn"),
                TypeKind::Class,
                "Bipedal character actor",
            ),
            (
                "UActorComponent",
                Some("UObject"),
                TypeKind::Class,
                "Reusable actor component",
            ),
            (
                "USceneComponent",
                Some("UActorComponent"),
                TypeKind::Class,
                "Component with transform",
            ),
            (
                "FVector",
                None,
                TypeKind::Struct,
                "3D floating-point vector (X, Y, Z)",
            ),
            (
                "FRotator",
                None,
                TypeKind::Struct,
                "3D rotation (Pitch, Yaw, Roll)",
            ),
            (
                "FTransform",
                None,
                TypeKind::Struct,
                "Translation, rotation, and scale",
            ),
            (
                "FString",
                None,
                TypeKind::Struct,
                "Unreal dynamic UTF string",
            ),
            (
                "FName",
                None,
                TypeKind::Struct,
                "Unreal hashed immutable identifier",
            ),
            (
                "FText",
                None,
                TypeKind::Struct,
                "Unreal localized display text",
            ),
            (
                "TArray",
                None,
                TypeKind::Struct,
                "Unreal dynamic array container",
            ),
            ("TMap", None, TypeKind::Struct, "Unreal hash map container"),
            ("TSet", None, TypeKind::Struct, "Unreal hash set container"),
        ];

        for (name, sup, kind, doc) in core_types {
            let mut ty = DbType {
                name: name.to_owned(),
                kind,
                super_type: sup.map(str::to_owned),
                doc: Some(doc.to_owned()),
                location: None,
                from_unreal: true,
                properties: BTreeMap::new(),
                methods: BTreeMap::new(),
                enum_values: Vec::new(),
            };
            match name {
                "FVector" => {
                    for f in ["X", "Y", "Z"] {
                        ty.properties.insert(
                            f.into(),
                            DbProperty {
                                name: f.into(),
                                type_name: "float".into(),
                                doc: None,
                                macro_spec: None,
                                location: None,
                                from_unreal: true,
                            },
                        );
                    }
                    ty.methods.insert(
                        "Size".into(),
                        DbMethod {
                            name: "Size".into(),
                            return_type: "float".into(),
                            params: vec![],
                            is_const: true,
                            is_event: false,
                            is_mixin: false,
                            is_ufunction: false,
                            doc: Some("Returns the length of this vector.".into()),
                            location: None,
                            from_unreal: true,
                        },
                    );
                }
                "AActor" => {
                    ty.methods.insert(
                        "GetActorLocation".into(),
                        DbMethod {
                            name: "GetActorLocation".into(),
                            return_type: "FVector".into(),
                            params: vec![],
                            is_const: true,
                            is_event: false,
                            is_mixin: false,
                            is_ufunction: true,
                            doc: Some("Returns the world-space location of the actor.".into()),
                            location: None,
                            from_unreal: true,
                        },
                    );
                    ty.methods.insert(
                        "SetActorLocation".into(),
                        DbMethod {
                            name: "SetActorLocation".into(),
                            return_type: "bool".into(),
                            params: vec![ParsedParam {
                                type_name: "FVector".into(),
                                name: "NewLocation".into(),
                                default_value: None,
                            }],
                            is_const: false,
                            is_event: false,
                            is_mixin: false,
                            is_ufunction: true,
                            doc: Some("Moves the actor to NewLocation.".into()),
                            location: None,
                            from_unreal: true,
                        },
                    );
                    ty.methods.insert(
                        "DestroyActor".into(),
                        DbMethod {
                            name: "DestroyActor".into(),
                            return_type: "void".into(),
                            params: vec![],
                            is_const: false,
                            is_event: false,
                            is_mixin: false,
                            is_ufunction: true,
                            doc: Some("Destroys this actor.".into()),
                            location: None,
                            from_unreal: true,
                        },
                    );
                }
                _ => {}
            }
            self.unreal_types.insert(name.to_owned(), ty);
        }
    }

    /// Recursively index all `.as` files under `root`.
    pub fn index_workspace(&mut self, root: &Path) -> usize {
        let mut count = 0;
        for entry in WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !matches!(
                    name.as_ref(),
                    ".git"
                        | "Intermediate"
                        | "Binaries"
                        | "Saved"
                        | "DerivedDataCache"
                        | "node_modules"
                        | "target"
                )
            })
            .flatten()
        {
            if entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("as"))
                && let Ok(text) = fs::read_to_string(entry.path())
            {
                let path_str = entry.path().to_string_lossy().into_owned();
                let uri = path_to_uri(&path_str);
                self.update_document(&uri, &path_str, text);
                count += 1;
            }
        }
        count
    }

    /// Parse/replace a single `.as` document and rebuild script symbol tables.
    pub fn update_document(&mut self, uri: &str, path: &str, text: String) -> ParsedModule {
        let parsed = parse_module(uri, path, &text);
        self.sources.insert(uri.to_owned(), text);
        self.modules.insert(uri.to_owned(), parsed.clone());
        self.rebuild_script_index();
        parsed
    }

    pub fn remove_document(&mut self, uri: &str) {
        self.sources.remove(uri);
        self.modules.remove(uri);
        self.rebuild_script_index();
    }

    fn rebuild_script_index(&mut self) {
        self.script_types.clear();
        self.global_functions.clear();
        self.mixins.clear();
        self.global_properties.clear();

        for m in self.modules.values() {
            for ty in &m.types {
                let db_ty = build_db_type(m, ty);
                self.script_types.insert(db_ty.name.clone(), db_ty);
            }
            for func in &m.functions {
                let dm = parsed_method_to_db(m, func);
                if func.is_mixin && !func.params.is_empty() {
                    let target = normalize_type_name(&func.params[0].type_name);
                    self.mixins.push((target, dm.clone()));
                }
                self.global_functions.insert(dm.name.clone(), dm);
            }
            for prop in &m.globals {
                let dp = parsed_prop_to_db(m, prop);
                self.global_properties.insert(dp.name.clone(), dp);
            }
        }
    }

    /// Merge live C++ reflection JSON pushed by Unreal Editor (`MessageType::DebugDatabase`).
    pub fn ingest_unreal_database(&mut self, json: &Value) -> usize {
        let Some(obj) = json.as_object() else {
            return 0;
        };
        let mut count = 0;
        for (raw_name, val) in obj {
            let Some(t_obj) = val.as_object() else {
                continue;
            };
            let is_enum = t_obj
                .get("isEnum")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_struct = t_obj
                .get("isStruct")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let name = raw_name.strip_prefix("__").unwrap_or(raw_name).to_owned();
            let kind = if is_enum {
                TypeKind::Enum
            } else if is_struct {
                TypeKind::Struct
            } else if raw_name.starts_with("__") {
                TypeKind::Namespace
            } else {
                TypeKind::Class
            };
            let super_type = t_obj
                .get("inherits")
                .or_else(|| t_obj.get("supertype"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let doc = t_obj.get("doc").and_then(Value::as_str).map(str::to_owned);

            let mut properties = BTreeMap::new();
            if let Some(props) = t_obj.get("properties").and_then(Value::as_object) {
                for (pname, pval) in props {
                    if let Some(arr) = pval.as_array() {
                        let type_name = arr
                            .first()
                            .and_then(Value::as_str)
                            .unwrap_or("auto")
                            .to_owned();
                        let pdoc = arr
                            .iter()
                            .skip(1)
                            .find_map(Value::as_str)
                            .filter(|s| *s != "NoEdit" && *s != "EditOnly")
                            .map(str::to_owned);
                        properties.insert(
                            pname.clone(),
                            DbProperty {
                                name: pname.clone(),
                                type_name,
                                doc: pdoc,
                                macro_spec: None,
                                location: None,
                                from_unreal: true,
                            },
                        );
                    }
                }
            }

            let mut methods = BTreeMap::new();
            if let Some(meths) = t_obj.get("methods").and_then(Value::as_array) {
                for mv in meths {
                    let Some(mname) = mv.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let return_type = mv
                        .get("return")
                        .and_then(Value::as_str)
                        .unwrap_or("void")
                        .to_owned();
                    let mut params = Vec::new();
                    if let Some(args) = mv.get("args").and_then(Value::as_array) {
                        for av in args {
                            params.push(ParsedParam {
                                type_name: av
                                    .get("type")
                                    .and_then(Value::as_str)
                                    .unwrap_or("auto")
                                    .to_owned(),
                                name: av
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                default_value: av
                                    .get("default")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            });
                        }
                    }
                    methods.insert(
                        mname.to_owned(),
                        DbMethod {
                            name: mname.to_owned(),
                            return_type,
                            params,
                            is_const: mv.get("const").and_then(Value::as_bool).unwrap_or(false),
                            is_event: mv.get("event").and_then(Value::as_bool).unwrap_or(false),
                            is_mixin: false,
                            is_ufunction: mv
                                .get("ufunction")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            doc: mv.get("doc").and_then(Value::as_str).map(str::to_owned),
                            location: None,
                            from_unreal: true,
                        },
                    );
                }
            }

            let enum_values = if is_enum {
                properties.keys().map(|k| (k.clone(), None)).collect()
            } else {
                Vec::new()
            };

            self.unreal_types.insert(
                name.clone(),
                DbType {
                    name,
                    kind,
                    super_type,
                    doc,
                    location: None,
                    from_unreal: true,
                    properties,
                    methods,
                    enum_values,
                },
            );
            count += 1;
        }
        count
    }

    pub fn get_type(&self, name: &str) -> Option<&DbType> {
        let clean = normalize_type_name(name);
        self.script_types
            .get(&clean)
            .or_else(|| self.unreal_types.get(&clean))
    }

    /// Collect all properties and methods along the inheritance chain + matching mixins.
    pub fn members_of_type(&self, type_name: &str) -> (Vec<DbProperty>, Vec<DbMethod>) {
        let mut props = Vec::new();
        let mut meths = Vec::new();
        let mut seen_props = HashSet::new();
        let mut seen_meths = HashSet::new();
        let mut visited_types = HashSet::new();

        let mut cur = Some(normalize_type_name(type_name));
        while let Some(tname) = cur {
            if !visited_types.insert(tname.clone()) {
                break;
            }
            if let Some(ty) = self.get_type(&tname) {
                for p in ty.properties.values() {
                    if seen_props.insert(p.name.clone()) {
                        props.push(p.clone());
                    }
                }
                for m in ty.methods.values() {
                    if seen_meths.insert(m.name.clone()) {
                        meths.push(m.clone());
                    }
                }
                for (target, mix) in &self.mixins {
                    if target == &tname && seen_meths.insert(mix.name.clone()) {
                        meths.push(mix.clone());
                    }
                }
                cur = ty.super_type.as_deref().map(normalize_type_name);
            } else {
                break;
            }
        }
        (props, meths)
    }

    /// Infer the type of a variable/receiver identifier in `uri` near `line`.
    pub fn infer_receiver_type(&self, uri: &str, line: u32, ident: &str) -> Option<String> {
        if (ident == "this" || ident == "Super" || ident == "super")
            && let Some(m) = self.modules.get(uri)
        {
            for ty in &m.types {
                if line >= ty.span.start.line && line <= ty.span.end.line {
                    return if ident == "this" {
                        Some(ty.name.clone())
                    } else {
                        ty.super_type.clone()
                    };
                }
            }
        }
        // Check if ident is itself a type/enum/namespace
        if self.get_type(ident).is_some() {
            return Some(ident.to_owned());
        }
        // Check enclosing class fields and method params
        if let Some(m) = self.modules.get(uri) {
            for ty in &m.types {
                if line >= ty.span.start.line && line <= ty.span.end.line {
                    for p in &ty.properties {
                        if p.name == ident {
                            return Some(normalize_type_name(&p.type_name));
                        }
                    }
                    for f in &ty.methods {
                        if line >= f.span.start.line && line <= f.span.end.line {
                            for arg in &f.params {
                                if arg.name == ident {
                                    return Some(normalize_type_name(&arg.type_name));
                                }
                            }
                        }
                    }
                }
            }
            for f in &m.functions {
                if line >= f.span.start.line && line <= f.span.end.line {
                    for arg in &f.params {
                        if arg.name == ident {
                            return Some(normalize_type_name(&arg.type_name));
                        }
                    }
                }
            }
            // Fallback: scan preceding lines in source for `Type ident` declaration
            if let Some(src) = self.sources.get(uri) {
                let preceding: Vec<&str> = src.lines().take(line as usize + 1).collect();
                for l in preceding.into_iter().rev().take(60) {
                    let trimmed = l.trim();
                    if let Some(pos) = trimmed.find(ident) {
                        let before = trimmed[..pos].trim();
                        let after = &trimmed[pos + ident.len()..];
                        let after_ok = after.is_empty()
                            || after.starts_with(';')
                            || after.starts_with(' ')
                            || after.starts_with('=');
                        if after_ok && !before.is_empty() {
                            let cand = before
                                .split_whitespace()
                                .last()
                                .unwrap_or("")
                                .trim_end_matches('&');
                            if !cand.is_empty()
                                && cand != "return"
                                && cand != "auto"
                                && (self.get_type(cand).is_some()
                                    || cand.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
                            {
                                return Some(normalize_type_name(cand));
                            }
                        }
                    }
                }
            }
        }
        None
    }

    pub fn find_definition(&self, uri: &str, line: u32, col: u32) -> Option<SymbolLocation> {
        let src = self.sources.get(uri)?;
        let (word, recv, _is_ns) = word_context_at(src, line, col);
        if word.is_empty() {
            return None;
        }
        if let Some(r) = recv {
            if let Some(r_type) = self.infer_receiver_type(uri, line, &r) {
                let (props, meths) = self.members_of_type(&r_type);
                if let Some(p) = props.into_iter().find(|p| p.name == word)
                    && p.location.is_some()
                {
                    return p.location;
                }
                if let Some(m) = meths.into_iter().find(|m| m.name == word)
                    && m.location.is_some()
                {
                    return m.location;
                }
            }
            if let Some(ty) = self.get_type(&r)
                && let Some((_, loc)) = ty.enum_values.iter().find(|(n, _)| n == &word)
                && loc.is_some()
            {
                return loc.clone();
            }
        }
        // Enclosing class members
        if let Some(m) = self.modules.get(uri) {
            for ty in &m.types {
                if line >= ty.span.start.line && line <= ty.span.end.line {
                    let (props, meths) = self.members_of_type(&ty.name);
                    if let Some(p) = props.into_iter().find(|p| p.name == word)
                        && p.location.is_some()
                    {
                        return p.location;
                    }
                    if let Some(f) = meths.into_iter().find(|f| f.name == word)
                        && f.location.is_some()
                    {
                        return f.location;
                    }
                }
            }
        }
        // Types, global functions, globals
        if let Some(ty) = self.script_types.get(&word) {
            return ty.location.clone();
        }
        if let Some(f) = self.global_functions.get(&word) {
            return f.location.clone();
        }
        if let Some(p) = self.global_properties.get(&word) {
            return p.location.clone();
        }
        None
    }

    pub fn find_references(&self, symbol: &str) -> Vec<SymbolLocation> {
        let mut out = Vec::new();
        if symbol.is_empty() {
            return out;
        }
        for m in self.modules.values() {
            for occ in &m.identifiers {
                if occ.text == symbol {
                    out.push(SymbolLocation {
                        uri: m.uri.clone(),
                        path: m.path.clone(),
                        span: occ.span,
                    });
                }
            }
        }
        out
    }

    pub fn hover_markdown(&self, uri: &str, line: u32, col: u32) -> Option<String> {
        let src = self.sources.get(uri)?;
        let (word, recv, _is_ns) = word_context_at(src, line, col);
        if word.is_empty() {
            return None;
        }

        if let Some(r) = recv
            && let Some(r_type) = self.infer_receiver_type(uri, line, &r)
        {
            let (props, meths) = self.members_of_type(&r_type);
            if let Some(m) = meths.into_iter().find(|m| m.name == word) {
                let mut md = format!("```angelscript\n{}\n```", m.signature());
                if let Some(doc) = m.doc {
                    md.push_str("\n\n");
                    md.push_str(&doc);
                }
                return Some(md);
            }
            if let Some(p) = props.into_iter().find(|p| p.name == word) {
                let mut md = format!("```angelscript\n{} {}.{}\n```", p.type_name, r_type, p.name);
                if let Some(doc) = p.doc {
                    md.push_str("\n\n");
                    md.push_str(&doc);
                }
                return Some(md);
            }
        }

        if let Some(ty) = self.get_type(&word) {
            let kind_kw = match ty.kind {
                TypeKind::Class => "class",
                TypeKind::Struct => "struct",
                TypeKind::Enum => "enum",
                TypeKind::Interface => "interface",
                TypeKind::Namespace => "namespace",
            };
            let header = match &ty.super_type {
                Some(sup) => format!("{kind_kw} {} : {sup}", ty.name),
                None => format!("{kind_kw} {}", ty.name),
            };
            let source = if ty.from_unreal {
                "Unreal C++ Reflection"
            } else {
                "AngelScript Module"
            };
            let mut md = format!("```angelscript\n{header}\n```\n*{source}*");
            if let Some(doc) = &ty.doc {
                md.push_str("\n\n");
                md.push_str(doc);
            }
            return Some(md);
        }

        if let Some(f) = self.global_functions.get(&word) {
            let mut md = format!("```angelscript\n{}\n```", f.signature());
            if let Some(doc) = &f.doc {
                md.push_str("\n\n");
                md.push_str(doc);
            }
            return Some(md);
        }

        // Check inferred local/member variable
        if let Some(inferred) = self.infer_receiver_type(uri, line, &word) {
            return Some(format!("```angelscript\n{inferred} {word}\n```"));
        }

        None
    }

    pub fn search_symbols(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let q = query.trim().to_lowercase();
        let mut hits = Vec::new();

        let all_types = self.script_types.values().chain(self.unreal_types.values());
        for ty in all_types {
            if q.is_empty() || ty.name.to_lowercase().contains(&q) {
                let kind_label = match ty.kind {
                    TypeKind::Class => "class",
                    TypeKind::Struct => "struct",
                    TypeKind::Enum => "enum",
                    TypeKind::Interface => "interface",
                    TypeKind::Namespace => "namespace",
                };
                let detail = ty
                    .super_type
                    .as_ref()
                    .map(|s| format!(": {s}"))
                    .unwrap_or_default();
                hits.push(SearchHit {
                    name: ty.name.clone(),
                    container: None,
                    kind_label,
                    detail,
                    location: ty.location.clone(),
                    from_unreal: ty.from_unreal,
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
            if !q.is_empty() {
                for m in ty.methods.values() {
                    if m.name.to_lowercase().contains(&q) {
                        hits.push(SearchHit {
                            name: m.name.clone(),
                            container: Some(ty.name.clone()),
                            kind_label: "method",
                            detail: m.signature(),
                            location: m.location.clone(),
                            from_unreal: m.from_unreal,
                        });
                        if hits.len() >= limit {
                            return hits;
                        }
                    }
                }
            }
        }

        for f in self.global_functions.values() {
            if q.is_empty() || f.name.to_lowercase().contains(&q) {
                hits.push(SearchHit {
                    name: f.name.clone(),
                    container: None,
                    kind_label: if f.is_mixin { "mixin" } else { "function" },
                    detail: f.signature(),
                    location: f.location.clone(),
                    from_unreal: f.from_unreal,
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
        hits
    }

    pub fn stats(&self) -> (usize, usize, usize) {
        (
            self.modules.len(),
            self.script_types.len(),
            self.unreal_types.len(),
        )
    }
}

fn build_db_type(m: &ParsedModule, ty: &ParsedType) -> DbType {
    let loc = SymbolLocation {
        uri: m.uri.clone(),
        path: m.path.clone(),
        span: ty.name_span,
    };
    let mut properties = BTreeMap::new();
    for p in &ty.properties {
        let dp = parsed_prop_to_db(m, p);
        properties.insert(dp.name.clone(), dp);
    }
    let mut methods = BTreeMap::new();
    for f in &ty.methods {
        let dm = parsed_method_to_db(m, f);
        methods.insert(dm.name.clone(), dm);
    }
    let enum_values = ty
        .enum_values
        .iter()
        .map(|(n, s)| {
            (
                n.clone(),
                Some(SymbolLocation {
                    uri: m.uri.clone(),
                    path: m.path.clone(),
                    span: *s,
                }),
            )
        })
        .collect();

    DbType {
        name: ty.name.clone(),
        kind: ty.kind,
        super_type: ty.super_type.clone(),
        doc: ty.doc.clone(),
        location: Some(loc),
        from_unreal: false,
        properties,
        methods,
        enum_values,
    }
}

fn parsed_method_to_db(m: &ParsedModule, f: &ParsedMethod) -> DbMethod {
    DbMethod {
        name: f.name.clone(),
        return_type: f.return_type.clone(),
        params: f.params.clone(),
        is_const: f.is_const,
        is_event: f.is_event,
        is_mixin: f.is_mixin,
        is_ufunction: f
            .macro_spec
            .as_deref()
            .is_some_and(|s| s.starts_with("UFUNCTION")),
        doc: f.doc.clone(),
        location: Some(SymbolLocation {
            uri: m.uri.clone(),
            path: m.path.clone(),
            span: f.name_span,
        }),
        from_unreal: false,
    }
}

fn parsed_prop_to_db(m: &ParsedModule, p: &ParsedProperty) -> DbProperty {
    DbProperty {
        name: p.name.clone(),
        type_name: p.type_name.clone(),
        doc: p.doc.clone(),
        macro_spec: p.macro_spec.clone(),
        location: Some(SymbolLocation {
            uri: m.uri.clone(),
            path: m.path.clone(),
            span: p.name_span,
        }),
        from_unreal: false,
    }
}

pub fn normalize_type_name(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches("const ")
        .trim_end_matches('&')
        .trim_end_matches("in")
        .trim_end_matches("out")
        .trim();
    match trimmed.find('<') {
        Some(idx) => trimmed[..idx].trim().to_owned(),
        None => trimmed.to_owned(),
    }
}

pub fn path_to_uri(path: &str) -> String {
    let norm = path.replace('\\', "/");
    if norm.starts_with("file://") {
        norm
    } else if norm.starts_with('/') {
        format!("file://{norm}")
    } else {
        format!("file:///{norm}")
    }
}

pub fn uri_to_path(uri: &str) -> String {
    let stripped = uri.strip_prefix("file://").unwrap_or(uri);
    #[cfg(windows)]
    let stripped = stripped.strip_prefix('/').unwrap_or(stripped);
    percent_decode(stripped)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merges_unreal_reflection_and_resolves_inherited_members() {
        let mut db = TypeDatabase::new();
        let ue_json = json!({
            "UMyNativeComponent": {
                "inherits": "UActorComponent",
                "doc": "Native C++ combat component",
                "properties": {
                    "MaxStamina": ["float", "Maximum stamina points"]
                },
                "methods": [
                    {
                        "name": "ConsumeStamina",
                        "return": "bool",
                        "args": [{"name": "Cost", "type": "float"}],
                        "const": false,
                        "ufunction": true,
                        "doc": "Consumes stamina"
                    }
                ]
            }
        });
        assert_eq!(db.ingest_unreal_database(&ue_json), 1);

        let src = r#"
UCLASS()
class UHeroCombatComp : UMyNativeComponent
{
    void TickDash()
    {
        this.ConsumeStamina(10.0f);
    }
};
"#;
        db.update_document(
            "file:///Script/HeroCombat.as",
            "/Script/HeroCombat.as",
            src.into(),
        );
        let (props, meths) = db.members_of_type("UHeroCombatComp");
        assert!(props.iter().any(|p| p.name == "MaxStamina"));
        assert!(meths.iter().any(|m| m.name == "ConsumeStamina"));

        let hover = db
            .hover_markdown("file:///Script/HeroCombat.as", 6, 15)
            .unwrap();
        assert!(hover.contains("bool ConsumeStamina(float Cost)"));
    }
}
