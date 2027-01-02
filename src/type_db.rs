//! Unified Unreal AngelScript symbol & type database combining:
//! 1. Built-in Unreal AngelScript primitives & core UE types
//! 2. Workspace `.as` modules parsed by `as_parser`
//! 3. Live C++ reflection types pushed from Unreal Editor over TCP 27099 (`DebugDatabase`)

use crate::as_parser::{
    AccessCursor, ParsedMethod, ParsedModule, ParsedParam, ParsedProperty, ParsedType, Span,
    TypeKind, ident_span_at, member_access_chain_in, parse_module, word_context_at,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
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
    /// True once an offline UE reflection cache (`*.ue-db.json`) has been loaded.
    pub unreal_cache_loaded: bool,
    /// Number of UE reflection types restored from the offline cache.
    pub unreal_cache_types: usize,
    /// Path of the offline cache file used by this database (set by load/save).
    pub unreal_cache_path: Option<PathBuf>,
    /// Method name -> return type from the last parsed script module(s); used to infer
    /// the type of `auto X = SomeMethod(...)` locals.
    pub type_methods: BTreeMap<String, String>,
    /// Per-document local declarations (`ident -> declared type text`, source order).
    pub local_decls: HashMap<String, Vec<(u32, String, String, String)>>,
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
        self.local_decls
            .insert(uri.to_owned(), collect_local_decls(&text));
        self.sources.insert(uri.to_owned(), text);
        self.modules.insert(uri.to_owned(), parsed.clone());
        self.rebuild_script_index();
        parsed
    }

    pub fn remove_document(&mut self, uri: &str) {
        self.sources.remove(uri);
        self.modules.remove(uri);
        self.local_decls.remove(uri);
        self.rebuild_script_index();
    }

    fn rebuild_script_index(&mut self) {
        self.script_types.clear();
        self.global_functions.clear();
        self.mixins.clear();
        self.global_properties.clear();
        self.type_methods.clear();

        for m in self.modules.values() {
            for ty in &m.types {
                let db_ty = build_db_type(m, ty);
                for meth in db_ty.methods.values() {
                    self.type_methods
                        .entry(meth.name.clone())
                        .or_insert_with(|| meth.return_type.clone());
                }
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

            match self.unreal_types.entry(name.clone()) {
                std::collections::btree_map::Entry::Occupied(mut occ) => {
                    let existing = occ.get_mut();
                    // Real UE-AS emits both `FVector` (struct) and `__FVector` (static
                    // namespace) across separate DebugDatabase chunks. Merge members
                    // instead of letting the namespace chunk wipe out struct fields/methods.
                    if existing.kind == TypeKind::Namespace && kind != TypeKind::Namespace {
                        existing.kind = kind;
                    }
                    if existing.super_type.is_none() {
                        existing.super_type = super_type;
                    }
                    if existing.doc.is_none() {
                        existing.doc = doc;
                    }
                    existing.properties.extend(properties);
                    existing.methods.extend(methods);
                    for ev in enum_values {
                        if !existing.enum_values.iter().any(|(n, _)| n == &ev.0) {
                            existing.enum_values.push(ev);
                        }
                    }
                }
                std::collections::btree_map::Entry::Vacant(vac) => {
                    vac.insert(DbType {
                        name,
                        kind,
                        super_type,
                        doc,
                        location: None,
                        from_unreal: true,
                        properties,
                        methods,
                        enum_values,
                    });
                }
            }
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
    ///
    /// Resolution order:
    /// 1. `this` / `Super` inside a class body.
    /// 2. The identifier is itself a known type / enum / namespace (`EDamageElement`, `FVector`).
    /// 3. Members of the enclosing class and its inheritance chain (`HealthComp` -> `UHealthComponent`).
    /// 4. Parameters of the enclosing method / free function (`Hit`, `const T& Name`, `T&out Name`).
    /// 5. Explicitly typed locals (`AHeroCharacter SpawnedHero = ...;`, `FCombatHitInfo Hit;`)
    ///    and `auto` locals whose initializer is `Cast<T>(...)`, `T(...)`, or a call to a
    ///    known function (`auto Hero = SpawnActor(...)`).
    /// 6. A textual fallback for any `Type ident` declaration within the preceding 60 lines.
    pub fn infer_receiver_type(&self, uri: &str, line: u32, ident: &str) -> Option<String> {
        if ident.is_empty() {
            return None;
        }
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
        let m = self.modules.get(uri)?;
        // Enclosing class: own properties first, then inherited properties along the chain.
        for ty in &m.types {
            if line >= ty.span.start.line && line <= ty.span.end.line {
                for p in &ty.properties {
                    if p.name == ident {
                        return Some(normalize_type_name(&p.type_name));
                    }
                }
                let (props, _) = self.members_of_type(&ty.name);
                if let Some(p) = props.iter().find(|p| p.name == ident) {
                    return Some(normalize_type_name(&p.type_name));
                }
            }
        }
        // Enclosing method parameters, then free-function parameters.
        for ty in &m.types {
            for f in &ty.methods {
                if line >= f.span.start.line
                    && line <= f.span.end.line
                    && let Some(arg) = f.params.iter().find(|p| p.name == ident)
                {
                    let ty_name = normalize_type_name(&arg.type_name);
                    if !ty_name.is_empty() && ty_name != "auto" {
                        return Some(ty_name);
                    }
                }
            }
        }
        for f in &m.functions {
            if line >= f.span.start.line
                && line <= f.span.end.line
                && let Some(arg) = f.params.iter().find(|p| p.name == ident)
            {
                let ty_name = normalize_type_name(&arg.type_name);
                if !ty_name.is_empty() && ty_name != "auto" {
                    return Some(ty_name);
                }
            }
        }
        // Locals declared in this document (explicit type OR `auto = Cast<T>/FuncCall(...)`).
        if let Some(uri_decls) = self.local_decls.get(uri) {
            let mut found: Option<&(u32, String, String, String)> = None;
            for d in uri_decls {
                if d.0 <= line && d.1 == ident {
                    found = Some(d);
                }
            }
            if let Some((_, _, ty, init)) = found {
                if !ty.is_empty() && ty != "auto" {
                    return Some(ty.clone());
                }
                if !init.is_empty()
                    && init.trim() != ident
                    && let Some(r) = self.resolve_expression_type(init, 0)
                {
                    return Some(r);
                }
            }
        }
        // Other identifiers declared later on the *same* line (one-line test bodies):
        // `void P() { Elem.; FCombatHitInfo Hit2; }` or `void P() { Elem.; default UHealthComponent HealthComp; }`.
        if let Some(src) = self.sources.get(uri)
            && let Some(current) = src.lines().nth(line as usize)
        {
            let cut = current
                .rfind(&format!("{ident}."))
                .or_else(|| current.rfind(&format!("{ident}::")))
                .map(|p| p + ident.len())
                .unwrap_or(0);
            let tail = &current[cut..];
            // Only declarations that come *after* the receiver use site on the same line
            // count; explicit types only (no `auto` lookahead, to avoid ordering ambiguity).
            let mut found: Option<String> = None;
            for seg in tail.split([';', '{', '}']) {
                let seg = seg.trim().trim_end_matches(',').trim();
                if seg.is_empty() {
                    continue;
                }
                if let Some(eq) = top_level_eq(seg) {
                    let head = seg[..eq].trim();
                    let init = seg[eq + 1..].trim();
                    let Some((ty_text, name)) = split_type_and_name(head) else {
                        continue;
                    };
                    if name != ident || init == ident {
                        continue;
                    }
                    let ty = normalize_type_name(&ty_text);
                    if !ty.is_empty() && ty != "auto" {
                        found = Some(ty);
                    } else if let Some(r) = self.resolve_expression_type(init, 0) {
                        found = Some(r);
                    }
                } else if let Some((ty_text, name)) = split_type_and_name(seg) {
                    let ty = normalize_type_name(&ty_text);
                    if name == ident && !ty.is_empty() && ty != "auto" {
                        found = Some(ty);
                    }
                }
            }
            if let Some(ty) = found {
                return Some(ty);
            }
        }
        // Textual fallback: any `Type ident` declaration within the preceding 60 lines.
        if let Some(src) = self.sources.get(uri) {
            let preceding: Vec<&str> = src.lines().take(line as usize + 1).collect();
            for l in preceding.into_iter().rev().take(60) {
                if let Some(ty_name) = self.infer_text_decl(l, ident) {
                    return Some(ty_name);
                }
            }
        }
        None
    }

    /// Strip a leading `This()` / `this.` prefix and resolve the expression to a type,
    /// following variable references (`auto X = Y;`) a bounded number of hops.
    fn resolve_expression_type(&self, expr: &str, hops: usize) -> Option<String> {
        let expr = expr.trim().trim_end_matches(';').trim();
        let expr = expr
            .strip_prefix("This()")
            .or_else(|| expr.strip_prefix("this"))
            .map(|r| r.trim_start_matches(['.', '-', '>']))
            .unwrap_or(expr)
            .trim();
        if expr.is_empty() {
            return None;
        }
        // Plain identifier: another local (`auto X = Y;` where `Y` is a known local).
        if expr.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && hops < 4 {
            if let Some(found) = self.lookup_any_local_type(expr, hops + 1) {
                return Some(found);
            }
            // `auto Hero = SomeClass;` -> class reference uses the class type.
            if let Some(ty) = self.get_type(expr) {
                return Some(ty.name.clone());
            }
        }
        self.type_from_initializer(expr)
    }

    /// Best-effort type of a local `ident` declared anywhere in the workspace.
    fn lookup_any_local_type(&self, ident: &str, hops: usize) -> Option<String> {
        let mut uris: Vec<&String> = self.local_decls.keys().collect();
        uris.sort();
        for uri in uris {
            let decls = &self.local_decls[uri];
            if let Some(d) = decls.iter().rev().find(|d| d.1 == ident) {
                if d.3.trim() == ident || d.1 == d.2 {
                    continue;
                }
                if !d.2.is_empty() && d.2 != "auto" {
                    return Some(d.2.clone());
                }
                if hops < 4 && !d.3.is_empty() {
                    return self.resolve_expression_type(&d.3, hops);
                }
            }
        }
        None
    }

    /// Resolve `/... = <expr>/` to a type:
    /// Resolve `/... = <expr>/` to a type:
    /// `Cast<T>(...)`, `CastEntry<T>(...)`, `T(...)` constructor, or a known function's
    /// return type (`SpawnActor(...)`, `CalculateMitigatedDamage(...)`).
    fn type_from_initializer(&self, init: &str) -> Option<String> {
        let expr = init.trim().trim_end_matches(';').trim();
        if expr.is_empty() {
            return None;
        }
        for prefix in ["Cast<", "CastEntry<", "CastFrom<"] {
            if let Some(rest) = expr.strip_prefix(prefix)
                && let Some(close) = rest.find('>')
            {
                let t = normalize_type_name(&rest[..close]);
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
        // Constructor call `T(...)` where T is a known type.
        let head: String = expr
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let rest = expr[head.len()..].trim_start();
        if head.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && rest.starts_with('(')
            && self.get_type(&head).is_some()
        {
            return Some(head);
        }
        // Function / method call `Foo(...)` whose return type is known.
        if head.is_empty() || !rest.starts_with('(') {
            return None;
        }
        let close = rest.rfind(')').unwrap_or(rest.len());
        let args = rest[1..close].trim();
        let mut ret = self.lookup_call_return_type(&head)?;
        ret = normalize_type_name(&ret);
        if ret.is_empty() || ret == "void" || ret == "auto" {
            return None;
        }
        // `Cast<T>(...)` / `CastEntry<T>(...)` results carry the template argument type.
        if ret == "Cast" || ret == "CastEntry" || ret == "CastFrom" {
            return generic_template_arg(args);
        }
        Some(ret)
    }

    /// Return type of a free function, global method, or a method declared on any known type.
    fn lookup_call_return_type(&self, func_name: &str) -> Option<String> {
        if let Some(f) = self.global_functions.get(func_name) {
            return Some(f.return_type.clone());
        }
        if let Some(ret) = self.type_methods.get(func_name) {
            return Some(ret.clone());
        }
        let mut best: Option<&str> = None;
        for ty in self.script_types.values().chain(self.unreal_types.values()) {
            if let Some(m) = ty.methods.get(func_name) {
                let ret = m.return_type.as_str();
                if ret.is_empty() || ret == "void" || ret == "auto" {
                    continue;
                }
                if best.is_none() || ret.len() > best.unwrap_or("").len() {
                    best = Some(ret);
                }
            }
        }
        best.map(str::to_owned)
    }

    /// Textual fallback: find `ident` in `Type ident` declaration position anywhere on the line.
    fn infer_text_decl(&self, raw_line: &str, ident: &str) -> Option<String> {
        let trimmed = raw_line.trim();
        for (pos, _) in trimmed.match_indices(ident).filter(|(p, _)| {
            let before_ok = *p == 0
                || !trimmed.as_bytes()[p - 1].is_ascii_alphanumeric()
                    && trimmed.as_bytes()[p - 1] != b'_'
                    && trimmed.as_bytes()[p - 1] != b'.'
                    && trimmed.as_bytes()[p - 1] != b':'
                    && trimmed.as_bytes()[p - 1] != b'>';
            let end = p + ident.len();
            let after_ok = end >= trimmed.len()
                || !trimmed.as_bytes()[end].is_ascii_alphanumeric()
                    && trimmed.as_bytes()[end] != b'_';
            before_ok && after_ok
        }) {
            let before = trimmed[..pos].trim();
            let after = &trimmed[pos + ident.len()..];
            // Declaration context: end of line, `;`, `=`, or a field modifier
            // (`in`/`out`/`const`/`&`/`<`). A trailing `.` is a member access
            // (the receiver itself), not the declaration site of `ident`.
            let after_trim = after.trim_start();
            let after_ok = after_trim.is_empty()
                || after_trim.starts_with(';')
                || after_trim.starts_with('=')
                || after_trim.starts_with('&')
                || after_trim.starts_with('<')
                || after_trim == "in"
                || after_trim.starts_with("in ")
                || after_trim == "out"
                || after_trim.starts_with("out ")
                || after_trim == "const"
                || after_trim.starts_with("const ");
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
        None
    }

    /// Walk a receiver chain (`SpawnedHero.HealthComp.` -> `["SpawnedHero", "HealthComp"]`)
    /// through local/field types and return the type of its last receiver, plus whether the
    /// chain is a pure `::` enum access.
    fn chain_receiver_type(
        &self,
        uri: &str,
        line: u32,
        chain: &crate::as_parser::MemberAccessChain,
    ) -> Option<(String, bool)> {
        let head = chain.receivers.first()?;
        let is_enum_chain = chain.op == crate::as_parser::MemberAccessOp::DoubleColon;
        let mut cur = self.infer_receiver_type(uri, line, head)?;
        for step in &chain.receivers[1..] {
            let (props, _) = self.members_of_type(&cur);
            let p = props.into_iter().find(|p| &p.name == step)?;
            cur = normalize_type_name(&p.type_name);
        }
        Some((cur, is_enum_chain))
    }

    pub fn find_definition(&self, uri: &str, line: u32, col: u32) -> Option<SymbolLocation> {
        let src = self.sources.get(uri)?;
        let (word, recv, _is_ns) = word_context_at(src, line, col);
        if word.is_empty() {
            return None;
        }
        // Receiver chain (`SpawnedHero.HealthComp.ApplyHit|`, `GetOwner().GetActorLocation|`).
        if let Some(line_str) = src.lines().nth(line as usize) {
            let (tok_start, tok_end) = ident_span_at(line_str, col);
            let chain = member_access_chain_in(line_str, AccessCursor::span(tok_start, tok_end))
                .or_else(|| {
                    let (word, _, _) = word_context_at(src, line, col);
                    chain_before_word(line_str, tok_start, &word)
                });
            if let Some(chain) = chain
                && let Some((r_type, _)) = self.chain_receiver_type(uri, line, &chain)
            {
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
                // Enum members through a chain (`SomeStruct.Element.Fire`).
                if let Some(ty) = self.get_type(&r_type)
                    && let Some((_, loc)) = ty.enum_values.iter().find(|(n, _)| n == &word)
                    && loc.is_some()
                {
                    return loc.clone();
                }
            }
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

        // Receiver chain (`SpawnedHero.HealthComp.ApplyHit`, `Hit.RawDamage`, `a.get().b`).
        if let Some(line_str) = src.lines().nth(line as usize) {
            let (tok_start, tok_end) = ident_span_at(line_str, col);
            let chain = member_access_chain_in(line_str, AccessCursor::span(tok_start, tok_end))
                .or_else(|| {
                    let (word, _, _) = word_context_at(src, line, col);
                    chain_before_word(line_str, tok_start, &word)
                });
            if let Some(chain) = chain
                && let Some((r_type, _)) = self.chain_receiver_type(uri, line, &chain)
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
                    let mut md =
                        format!("```angelscript\n{} {}.{}\n```", p.type_name, r_type, p.name);
                    if let Some(doc) = p.doc {
                        md.push_str("\n\n");
                        md.push_str(&doc);
                    }
                    return Some(md);
                }
                if let Some(ty) = self.get_type(&r_type)
                    && ty.kind == TypeKind::Enum
                    && ty.enum_values.iter().any(|(n, _)| n == &word)
                {
                    let mut md =
                        format!("```angelscript\n{}::{} : {}\n```", ty.name, word, ty.name);
                    let source = if ty.from_unreal {
                        "Unreal C++ Reflection"
                    } else {
                        "AngelScript Module"
                    };
                    md.push_str(&format!("\n*{source}*"));
                    if let Some(doc) = &ty.doc {
                        md.push_str("\n\n");
                        md.push_str(doc);
                    }
                    return Some(md);
                }
            }
        }
        // Enum member access (`EDamageElement.Fire` / `EDamageElement::Fire`).
        if let Some(r) = recv.as_deref()
            && let Some(ty) = self.get_type(r)
            && ty.kind == TypeKind::Enum
            && ty.enum_values.iter().any(|(n, _)| n == &word)
        {
            let mut md = format!("```angelscript\n{}::{} : {}\n```", ty.name, word, ty.name);
            let source = if ty.from_unreal {
                "Unreal C++ Reflection"
            } else {
                "AngelScript Module"
            };
            md.push_str(&format!("\n*{source}*"));
            if let Some(doc) = &ty.doc {
                md.push_str("\n\n");
                md.push_str(doc);
            }
            return Some(md);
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

    // ---- Offline UE reflection cache (`<cache_dir>/<fnv1a16>.ue-db.json`) ----

    /// Directory holding offline UE reflection caches:
    /// `WINC_UE_AS_CACHE_DIR` when set and non-empty, otherwise `$HOME/.winc-unreal-as/cache`
    /// (falling back to `USERPROFILE` on Windows).
    pub fn cache_dir() -> Option<PathBuf> {
        if let Ok(dir) = std::env::var("WINC_UE_AS_CACHE_DIR") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .map(|home| home.join(".winc-unreal-as").join("cache"))
    }

    /// Cache file for a workspace: `<cache_dir>/<fnv1a_64_16hex>.ue-db.json`,
    /// or `<cache_dir>/default.ue-db.json` when no workspace root is given.
    pub fn cache_path_for_workspace(workspace_root: Option<&Path>) -> Option<PathBuf> {
        let dir = Self::cache_dir()?;
        let file_name = match workspace_root {
            Some(root) => format!(
                "{}.ue-db.json",
                fnv1a_64_hex(normalize_workspace_path(root).as_bytes())
            ),
            None => "default.ue-db.json".to_owned(),
        };
        Some(dir.join(file_name))
    }

    /// Atomically persist a raw `DebugDatabase` payload for the given workspace.
    /// Writes `<name>.tmp.<pid>` in the same directory, then renames it over the target.
    pub fn save_unreal_database_cache(
        workspace_root: Option<&Path>,
        json: &Value,
    ) -> std::io::Result<PathBuf> {
        let path = Self::cache_path_for_workspace(workspace_root).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no UE reflection cache directory available (HOME / WINC_UE_AS_CACHE_DIR unset)",
            )
        })?;
        let dir = path
            .parent()
            .ok_or_else(|| std::io::Error::other("cache path has no parent directory"))?;
        fs::create_dir_all(dir)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| std::io::Error::other("cache path has no UTF-8 file name"))?;
        let tmp_path = dir.join(format!("{file_name}.tmp.{}", std::process::id()));
        // Pretty-printed JSON is still valid JSON and keeps the on-disk cache diff-friendly.
        let serialized = serde_json::to_vec_pretty(json)
            .map_err(|e| std::io::Error::other(format!("serialize UE cache: {e}")))?;
        fs::write(&tmp_path, serialized)?;
        if let Err(first_err) = fs::rename(&tmp_path, &path) {
            // Windows cannot rename over an existing file: drop the target and retry once.
            #[cfg(windows)]
            {
                let _ = first_err;
                let _ = fs::remove_file(&path);
                if let Err(retry_err) = fs::rename(&tmp_path, &path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(retry_err);
                }
            }
            #[cfg(not(windows))]
            {
                let _ = fs::remove_file(&tmp_path);
                return Err(first_err);
            }
        }
        Ok(path)
    }

    /// Load the offline UE reflection cache for the workspace, merging it into
    /// [`TypeDatabase::unreal_types`]. Missing/corrupt caches silently yield `0`.
    pub fn load_unreal_database_cache(&mut self, workspace_root: Option<&Path>) -> usize {
        let Some(path) = Self::cache_path_for_workspace(workspace_root) else {
            return 0;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return 0;
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            return 0;
        };
        let loaded = self.ingest_unreal_database(&val);
        if loaded > 0 {
            self.unreal_cache_loaded = true;
            self.unreal_cache_types = loaded;
            self.unreal_cache_path = Some(path);
        }
        loaded
    }

    /// Remove the workspace's offline UE reflection cache file (if present), reset
    /// [`TypeDatabase::unreal_types`] back to the built-in seeds and clear the cache state.
    /// Returns `true` when a cache file existed and was removed.
    pub fn clear_unreal_database_cache(&mut self, workspace_root: Option<&Path>) -> bool {
        let mut removed = false;
        if let Some(path) = Self::cache_path_for_workspace(workspace_root)
            && path.is_file()
        {
            removed = fs::remove_file(&path).is_ok();
        }
        self.unreal_types.clear();
        self.seed_builtins();
        self.unreal_cache_loaded = false;
        self.unreal_cache_types = 0;
        self.unreal_cache_path = None;
        removed
    }

    /// One-line, human-readable description of the offline UE reflection cache state,
    /// e.g. `UE cache: 1 type from /cache/<hash>.ue-db.json (offline)`.
    pub fn describe_unreal_cache(&self) -> String {
        let n = self.unreal_cache_types;
        let noun = if n == 1 { "type" } else { "types" };
        let path = self
            .unreal_cache_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        match (self.unreal_cache_loaded, self.unreal_connected) {
            (true, true) => format!("UE cache: {n} {noun} from {path} (refreshed by live UE)"),
            (true, false) => format!("UE cache: {n} {noun} from {path} (offline)"),
            (false, true) => "UE cache: live UE connection".to_owned(),
            (false, false) => "UE cache: none loaded".to_owned(),
        }
    }
}

/// Chain for a member token that is truncated in source: completion may call this with
/// `word` = identifier being typed, which is not present in `line` after `tok_start`.
/// Scans `line[..tok_start]` for the operator and receivers ending there.
fn chain_before_word(
    line: &str,
    tok_start: u32,
    word: &str,
) -> Option<crate::as_parser::MemberAccessChain> {
    if word.is_empty() {
        return None;
    }
    let mut chain = member_access_chain_in(line, AccessCursor::at(tok_start))?;
    chain.has_member_token = true;
    chain.cursor_start = tok_start;
    Some(chain)
}

/// Extract `(line_index, ident, declared_type, initializer)` local declarations.
/// Used so `auto` locals can be resolved against their own initializer at the right scope.
fn collect_local_decls(src: &str) -> Vec<(u32, String, String, String)> {
    let mut out = Vec::new();
    for (line_idx, raw) in src.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('*')
            || trimmed.starts_with("/*")
            || trimmed.starts_with('#')
        {
            continue;
        }
        // Split `void P() { auto X = ...; Y = ...; }` into statement-level segments.
        for seg in trimmed.split([';', '{', '}']) {
            let seg = seg.trim();
            if seg.is_empty() {
                continue;
            }
            let Some(eq) = top_level_eq(seg) else {
                continue;
            };
            let head = seg[..eq].trim();
            let init = seg[eq + 1..].trim();
            // Only scan statements that look like simple local declarations. A statement
            // starting with a lowercase keyword (`if`, `for`, `return`, ...) is never a
            // declaration; `auto`, `const`, `default` and `private` are allowed modifiers.
            if !head.is_empty()
                && head.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && !head.starts_with("auto ")
                && !head.starts_with("const ")
                && !head.starts_with("default ")
                && !head.starts_with("private ")
                && !head.starts_with("protected ")
            {
                continue;
            }
            // Walk identifiers in `head` from the end: `[attr] Type [*|&] ident`.
            let Some((ty_text, ident)) = split_type_and_name(head) else {
                continue;
            };
            let ty = normalize_type_name(&ty_text);
            if ident.is_empty() || ty.is_empty() {
                continue;
            }
            out.push((line_idx as u32, ident, ty, init.to_owned()));
        }
    }
    out
}

/// Split `[modifiers] Type [*|&] ident` into `(type_text, ident)`.
fn split_type_and_name(head: &str) -> Option<(String, String)> {
    let mut end = head.len();
    // Drop trailing `*`/`&`/whitespace.
    while end > 0 && matches!(head.as_bytes()[end - 1], b' ' | b'\t' | b'&' | b'*') {
        end -= 1;
    }
    let bytes = head.as_bytes();
    let mut ident_end = end;
    while ident_end > 0
        && (bytes[ident_end - 1].is_ascii_alphanumeric() || bytes[ident_end - 1] == b'_')
    {
        ident_end -= 1;
    }
    let ident = head[ident_end..end].to_owned();
    if ident.is_empty() || ident.chars().next()?.is_ascii_digit() {
        return None;
    }
    let before = head[..ident_end].trim_end();
    // Strip trailing `&`/`*` after the type.
    let before = before.trim_end_matches(['&', '*', '!']).trim_end();
    if before.is_empty() {
        return None;
    }
    // Type is the last whitespace-delimited token, unless it is a generic `<...>`
    // instantiation with inner spaces (`TSubclassOf<AHeroCharacter>`, `TMap<FName, int>`).
    let mut ty_start = before
        .rfind(|c: char| c.is_whitespace())
        .map(|i| i + 1)
        .unwrap_or(0);
    if before[ty_start..].contains('<') {
        // Walk back to the token that opens the generic.
        let open = before[ty_start..].find('<').map(|i| ty_start + i)?;
        ty_start = before[..open]
            .rfind(|c: char| c.is_whitespace())
            .map(|i| i + 1)
            .unwrap_or(0);
    }
    let ty_text = before[ty_start..].trim();
    if ty_text.is_empty() || !ty_text.chars().next()?.is_ascii_alphabetic() {
        return None;
    }
    // Reject statements (`return X = ...`, `if (X = ...)`, member access lhs `a.b = ...`).
    let prev_word = before[..ty_start].split_whitespace().last().unwrap_or("");
    if matches!(
        prev_word,
        "return" | "if" | "else" | "while" | "for" | "case" | "new" | "delete"
    ) || ty_text.contains('.')
        || ty_text.contains(':')
        || ty_text.starts_with('(')
    {
        return None;
    }
    Some((ty_text.to_owned(), ident))
}

/// Index of the first `=` that is not part of `==`, `!=`, `<=`, `>=`, `+=`, etc.
/// Brackets are NOT tracked depth-wise: one-line bodies such as
/// `void P() { auto X = Cast<A>(this); X.; }` put the declaration inside an unclosed `{`,
/// and a generic `<T>` in the initializer must not confuse the scan.
fn top_level_eq(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'=' {
            let prev = if i > 0 { bytes[i - 1] } else { 0 };
            let next = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
            if prev != b'!' && prev != b'<' && prev != b'>' && prev != b'=' && next != b'=' {
                return Some(i);
            }
        }
    }
    None
}

/// FNV-1a 64-bit hash rendered as lowercase hex (zero-padded to 16 chars).
fn fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Stable, platform-normalised string used as the FNV-1a input for a workspace root:
/// forward slashes, no trailing slash (except for a bare root), `file://` prefix stripped,
/// `~` expanded when `HOME` is known.
fn normalize_workspace_path(root: &Path) -> String {
    let raw = root.to_string_lossy();
    let stripped = raw.strip_prefix("file://").unwrap_or(&raw);
    let mut s = stripped.replace('\\', "/");
    if (s == "~" || s.starts_with("~/"))
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        let home = home.to_string_lossy().replace('\\', "/");
        s = format!("{}{}", home.trim_end_matches('/'), &s[1..]);
    }
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix("//?/") {
            s = rest.to_owned();
        }
    }
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') {
        "/".to_owned()
    } else {
        trimmed.to_owned()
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
    let mut trimmed = raw.trim();
    // Strip parameter direction / const modifiers that precede or follow the type name:
    // `const T&`, `T& out`, `T out`, `T in`, `T&in`.
    loop {
        let before = trimmed;
        for prefix in ["const ", "inout ", "out ", "in "] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                trimmed = rest.trim_start();
            }
        }
        for suffix in [
            " const", "& inout", "&out", "&out ", "& out", "& in", "&in", "&", " out", " in",
        ] {
            if let Some(rest) = trimmed.strip_suffix(suffix) {
                trimmed = rest.trim_end();
            }
        }
        if trimmed == before {
            break;
        }
    }
    let trimmed = trimmed.trim();
    match trimmed.find('<') {
        Some(idx) => trimmed[..idx].trim().to_owned(),
        None => trimmed.to_owned(),
    }
}

/// If `raw_type` is a generic instantiation (`TArray<FVector>`, `TSubclassOf<AHeroCharacter>`),
/// return the first template argument normalised.
pub fn generic_template_arg(raw_type: &str) -> Option<String> {
    let start = raw_type.find('<')?;
    let end = raw_type.rfind('>')?;
    if end <= start + 1 {
        return None;
    }
    let inner = raw_type[start + 1..end].trim();
    let first = inner.split(',').next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(normalize_type_name(first))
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

    fn temp_cache_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc_as_type_db_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn parses_default_property_macro_property_and_infers_member_and_enum_types() {
        let mut db = TypeDatabase::new();
        let src_all = r#"UENUM()
enum EDamageElement
{
    Fire,
    Ice,
    Lightning,
    Physical,
};

USTRUCT()
struct FCombatHitInfo
{
    float32 RawDamage = 25.0f;
    float32 Armor = 0.0f;
    EDamageElement Element = EDamageElement.Physical;
};

UCLASS()
class UHealthComponent : UActorComponent
{
    UPROPERTY(EditAnywhere, BlueprintReadOnly)
    float32 MaxHealth = 100.0f;

    float32 ApplyHit(FCombatHitInfo Hit) { return Hit.RawDamage; }
};

UCLASS()
class AHeroCharacter : ACharacter
{
    UPROPERTY(DefaultComponent, Category = "Hero")
    UHealthComponent HealthComp;

    default UHealthComponent DefaultComp;

    UPROPERTY(EditAnywhere)
    float32 MaxHealth = 100.0f;

    UFUNCTION(BlueprintCallable)
    void TakeHit(FCombatHitInfo Hit) { }

    void Tick()
    {
        FCombatHitInfo LocalHit;
        AHeroCharacter SpawnedHero = this;
        const UHealthComponent& CompRef = HealthComp;
        auto CastComp = Cast<UHealthComponent>(this);
        HealthComp.ApplyHit;
        DefaultComp.ApplyHit;
        LocalHit.RawDamage;
        SpawnedHero.TakeHit;
        CompRef.MaxHealth;
        CastComp.ApplyHit;
        EDamageElement::;
        EDamageElement.;
    }
};
"#;
        db.update_document("file:///Script/Hero.as", "/Script/Hero.as", src_all.into());

        // `UPROPERTY(DefaultComponent)` + following line, and `default UHealthComponent X;`
        let hero = db.get_type("AHeroCharacter").unwrap();
        assert!(
            hero.properties.contains_key("HealthComp"),
            "HealthComp missing"
        );
        assert!(
            hero.properties.contains_key("DefaultComp"),
            "DefaultComp missing"
        );
        assert_eq!(hero.properties["HealthComp"].type_name, "UHealthComponent");

        // Enum values after both `::` and `.`
        let en = db.get_type("EDamageElement").unwrap();
        assert_eq!(en.kind, TypeKind::Enum);
        let names: Vec<&str> = en.enum_values.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["Fire", "Ice", "Lightning", "Physical"]);

        // Member inference from field, default field, local and parameter.
        assert_eq!(
            db.infer_receiver_type("file:///Script/Hero.as", 45, "HealthComp"),
            Some("UHealthComponent".to_owned())
        );
        assert_eq!(
            db.infer_receiver_type("file:///Script/Hero.as", 45, "DefaultComp"),
            Some("UHealthComponent".to_owned())
        );
        assert_eq!(
            db.infer_receiver_type("file:///Script/Hero.as", 45, "LocalHit"),
            Some("FCombatHitInfo".to_owned())
        );
        assert_eq!(
            db.infer_receiver_type("file:///Script/Hero.as", 45, "SpawnedHero"),
            Some("AHeroCharacter".to_owned())
        );
        assert_eq!(
            db.infer_receiver_type("file:///Script/Hero.as", 45, "CastComp"),
            Some("UHealthComponent".to_owned())
        );
        assert_eq!(
            db.infer_receiver_type("file:///Script/Hero.as", 45, "CompRef"),
            Some("UHealthComponent".to_owned())
        );

        // Definition of enum members via `::` and `.` resolves to the enum value spans.
        let src = db.sources.get("file:///Script/Hero.as").unwrap().clone();
        let fire_span = en.enum_values[0].1.clone().unwrap();
        assert_eq!(
            fire_span.span.start.line, 3,
            "Fire span {:?}",
            fire_span.span
        );
        let local_line = src
            .lines()
            .position(|l| l.contains("EDamageElement::;"))
            .unwrap() as u32;
        // `EDamageElement::Fire` / `EDamageElement.Fire` hover through the enum path:
        assert!(
            db.hover_markdown("file:///Script/Hero.as", local_line, 9)
                .is_some()
        );
        let use_line = src
            .lines()
            .position(|l| l.contains("EDamageElement Element = EDamageElement.Physical;"))
            .unwrap() as u32;
        let colon = src
            .lines()
            .nth(use_line as usize)
            .unwrap()
            .find("EDamageElement.Physical")
            .unwrap();
        let def = db
            .find_definition(
                "file:///Script/Hero.as",
                use_line,
                (colon + "EDamageElement.".len()) as u32,
            )
            .expect("definition of enum member via '.'");
        assert_eq!(def.span, en.enum_values[3].1.clone().unwrap().span);
        assert_eq!(def.span.start.line, 6, "Physical span {:?}", def.span);

        // clear_unreal_database_cache resets unreal_types to the built-in seed set.
        let ws = Path::new("/proj/ClearCacheUnit");
        let mut fresh = TypeDatabase::new();
        fresh.unreal_types.insert(
            "ACachedOnlyType".into(),
            DbType {
                name: "ACachedOnlyType".into(),
                kind: TypeKind::Class,
                super_type: Some("AActor".into()),
                doc: None,
                location: None,
                from_unreal: true,
                properties: BTreeMap::new(),
                methods: BTreeMap::new(),
                enum_values: Vec::new(),
            },
        );
        fresh.unreal_cache_loaded = true;
        fresh.unreal_cache_types = 1;
        fresh.unreal_cache_path = Some(PathBuf::from("/tmp/does-not-exist.ue-db.json"));
        assert!(!fresh.clear_unreal_database_cache(Some(ws)));
        assert!(fresh.get_type("ACachedOnlyType").is_none());
        assert!(fresh.get_type("AActor").is_some());
        assert!(!fresh.unreal_cache_loaded);
        assert_eq!(fresh.unreal_cache_types, 0);
        assert!(fresh.unreal_cache_path.is_none());
        assert!(fresh.get_type("FVector").is_some());
    }

    #[test]
    fn chained_receiver_hover_and_definition_resolve_through_fields() {
        let mut db = TypeDatabase::new();
        let src = r#"UCLASS()
class UHealthComponent : UActorComponent
{
    UPROPERTY(EditAnywhere)
    float32 MaxHealth = 100.0f;

    float32 ApplyHit(FCombatHitInfo Hit) { return Hit.RawDamage; }
};

USTRUCT()
struct FCombatHitInfo
{
    float32 RawDamage = 25.0f;
};

UCLASS()
class AHeroCharacter : ACharacter
{
    UPROPERTY(DefaultComponent)
    UHealthComponent HealthComp;
};

UCLASS()
class ASandboxGameMode : AGameModeBase
{
    private AHeroCharacter SpawnedHero = nullptr;

    void StartPlay()
    {
        SpawnedHero.HealthComp.ApplyHit;
        SpawnedHero.HealthComp.MaxHealth;
    }
};
"#;
        db.update_document("file:///Script/Chain.as", "/Script/Chain.as", src.into());
        let lines: Vec<&str> = src.lines().collect();
        let apply_line = lines
            .iter()
            .position(|l| l.trim() == "SpawnedHero.HealthComp.ApplyHit;")
            .unwrap() as u32;
        let max_line = lines
            .iter()
            .position(|l| l.trim() == "SpawnedHero.HealthComp.MaxHealth;")
            .unwrap() as u32;
        let apply_col =
            (lines[apply_line as usize].find("ApplyHit").unwrap() + "ApplyHit".len() - 2) as u32;
        let max_col = (lines[max_line as usize].find("MaxHealth").unwrap() + 2) as u32;

        let hover = db
            .hover_markdown("file:///Script/Chain.as", apply_line, apply_col)
            .expect("hover through chain");
        assert!(
            hover.contains("float32 ApplyHit(FCombatHitInfo Hit)"),
            "hover: {hover}"
        );
        let def = db
            .find_definition("file:///Script/Chain.as", apply_line, apply_col)
            .expect("definition through chain");
        let apply_def_line = lines
            .iter()
            .position(|l| l.contains("float32 ApplyHit("))
            .unwrap() as u32;
        assert_eq!(def.span.start.line, apply_def_line);
        assert_eq!(
            def.span.start.col as usize,
            lines[apply_def_line as usize].find("ApplyHit").unwrap()
        );

        let hover_prop = db
            .hover_markdown("file:///Script/Chain.as", max_line, max_col)
            .expect("property hover through chain");
        assert!(
            hover_prop.contains("float32 UHealthComponent.MaxHealth"),
            "hover: {hover_prop}"
        );
    }

    #[test]
    fn fnv1a_64_matches_reference_vectors() {
        assert_eq!(fnv1a_64_hex(b""), "cbf29ce484222325");
        assert_eq!(fnv1a_64_hex(b"a"), "af63dc4c8601ec8c");
        assert_eq!(fnv1a_64_hex(b"foobar"), "85944171f73967e8");
    }

    #[test]
    fn cache_path_is_stable_across_equivalent_workspace_spellings() {
        let _lock = crate::lsp::tests::CACHE_DIR_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = crate::lsp::tests::EnvRestore {
            key: "WINC_UE_AS_CACHE_DIR",
            prev: std::env::var_os("WINC_UE_AS_CACHE_DIR"),
        };
        let dir = TypeDatabase::cache_dir().expect("cache dir must resolve in tests");
        let dir_display = dir.display().to_string();
        let plain = TypeDatabase::cache_path_for_workspace(Some(Path::new("/proj/Game"))).unwrap();
        let trailing =
            TypeDatabase::cache_path_for_workspace(Some(Path::new("/proj/Game/"))).unwrap();
        let backslashes =
            TypeDatabase::cache_path_for_workspace(Some(Path::new("\\proj\\Game\\"))).unwrap();
        let file_uri =
            TypeDatabase::cache_path_for_workspace(Some(Path::new("file:///proj/Game"))).unwrap();
        let default_slot = TypeDatabase::cache_path_for_workspace(None).unwrap();

        assert_eq!(plain, trailing);
        assert_eq!(plain, backslashes);
        assert_eq!(plain, file_uri);
        assert_eq!(default_slot, dir.join("default.ue-db.json"));
        let name = plain.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), ".ue-db.json".len() + 16, "name: {name}");
        assert!(name.ends_with(".ue-db.json"));
        assert_eq!(plain, dir.join(name));
        assert!(plain.parent().unwrap().display().to_string() == dir_display);
        assert_ne!(plain, default_slot);
        assert_ne!(
            TypeDatabase::cache_path_for_workspace(Some(Path::new("/proj/Other"))).unwrap(),
            plain
        );
    }

    #[test]
    fn cache_roundtrip_and_corrupt_cache_is_ignored() {
        let _lock = crate::lsp::tests::CACHE_DIR_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = temp_cache_dir("roundtrip");
        let _restore = crate::lsp::tests::EnvRestore::set("WINC_UE_AS_CACHE_DIR", dir.as_os_str());
        let ws = Path::new("/proj/Roundtrip");

        let payload = json!({
            "__SomeNamespace": {
                "methods": [{"name": "CallMixin", "return": "void"}]
            },
            "ACachedUeActor": {
                "inherits": "AActor",
                "doc": "C++ actor cached on disk",
                "properties": {
                    "CachedHealth": ["float", "Health from cache"]
                },
                "methods": [
                    {
                        "name": "GetCachedPower",
                        "return": "float",
                        "args": [{"name": "Scale", "type": "float", "default": "1.0"}],
                        "const": true,
                        "ufunction": true,
                        "doc": "Returns cached power"
                    }
                ]
            }
        });

        // Missing cache -> silent 0, no panic.
        let mut db = TypeDatabase::new();
        assert_eq!(db.load_unreal_database_cache(Some(ws)), 0);
        assert!(!db.unreal_cache_loaded);
        assert_eq!(db.unreal_cache_types, 0);
        assert!(db.unreal_cache_path.is_none());
        assert!(db.describe_unreal_cache().contains("none loaded"));

        // Save -> atomic write: target exists and no leftover .tmp.<pid> file remains.
        let saved = TypeDatabase::save_unreal_database_cache(Some(ws), &payload).unwrap();
        assert_eq!(
            saved,
            TypeDatabase::cache_path_for_workspace(Some(ws)).unwrap()
        );
        assert!(saved.is_file(), "cache file missing: {}", saved.display());
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
        let on_disk: Value = serde_json::from_str(&fs::read_to_string(&saved).unwrap()).unwrap();
        assert_eq!(on_disk, payload);

        // Overwriting an existing cache also succeeds.
        let saved_again = TypeDatabase::save_unreal_database_cache(Some(ws), &payload).unwrap();
        assert_eq!(saved_again, saved);

        // Load into a fresh database.
        let mut db = TypeDatabase::new();
        assert_eq!(db.load_unreal_database_cache(Some(ws)), 2);
        assert!(db.unreal_cache_loaded);
        assert_eq!(db.unreal_cache_types, 2);
        assert_eq!(db.unreal_cache_path.as_deref(), Some(saved.as_path()));
        let ty = db.get_type("ACachedUeActor").expect("cached type");
        assert_eq!(ty.super_type.as_deref(), Some("AActor"));
        assert!(ty.from_unreal);
        assert!(ty.methods.contains_key("GetCachedPower"));
        assert!(ty.properties.contains_key("CachedHealth"));
        // Namespace "__" prefix is stripped, kind is Namespace.
        assert!(matches!(
            db.get_type("SomeNamespace").unwrap().kind,
            TypeKind::Namespace
        ));
        // Built-ins and inherited members remain intact.
        assert!(
            db.members_of_type("ACachedUeActor")
                .1
                .iter()
                .any(|m| m.name == "GetActorLocation")
        );
        let desc = db.describe_unreal_cache();
        assert!(
            desc.contains("2 types") && desc.contains("offline"),
            "desc: {desc}"
        );

        // Corrupt cache -> silent 0, state untouched.
        fs::write(&saved, "{ not valid json").unwrap();
        let mut db = TypeDatabase::new();
        assert_eq!(db.load_unreal_database_cache(Some(ws)), 0);
        assert!(!db.unreal_cache_loaded);
        assert!(db.unreal_cache_path.is_none());

        // Non-object JSON -> silent 0.
        fs::write(&saved, "[1, 2, 3]").unwrap();
        assert_eq!(db.load_unreal_database_cache(Some(ws)), 0);

        // Unreadable path (directory instead of file) -> silent 0.
        let _ = fs::remove_file(&saved);
        fs::create_dir_all(&saved).unwrap();
        assert_eq!(db.load_unreal_database_cache(Some(ws)), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ingest_unreal_database_merges_namespace_chunk_into_existing_struct() {
        let mut db = TypeDatabase::new();
        db.ingest_unreal_database(&serde_json::json!({
            "FVector": {
                "isStruct": true,
                "properties": { "X": ["float"], "Y": ["float"], "Z": ["float"] },
                "methods": [{ "name": "Size", "return": "float", "args": [] }]
            }
        }));
        db.ingest_unreal_database(&serde_json::json!({
            "__FVector": {
                "properties": { "ZeroVector": ["FVector"], "UpVector": ["FVector"] },
                "methods": []
            }
        }));
        let fv = db.get_type("FVector").expect("FVector should exist");
        assert_eq!(fv.kind, TypeKind::Struct);
        assert!(fv.properties.contains_key("X"));
        assert!(fv.properties.contains_key("ZeroVector"));
        assert!(fv.methods.contains_key("Size"));
    }
}
