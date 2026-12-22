use std::path::Path;

use data_encoding::HEXLOWER;
use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::{
    Argument, ArrowFunctionBody, BindingPattern, Declaration, ExportDefaultDeclarationKind,
    Expression, ModuleExportName, Program, Statement, TSModuleReference, VariableDeclarationKind,
};
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::{Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};
use oxc_transformer::{TransformOptions, Transformer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ok")]
pub enum WorkflowCompileResult {
    #[serde(rename = "true")]
    Ok {
        js: String,
        #[serde(rename = "sourceHash")]
        source_hash: String,
    },
    #[serde(rename = "false")]
    Err { issues: Vec<CompileIssue> },
}

impl WorkflowCompileResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}

/// Strips TypeScript syntax via `oxc_parser` -> `oxc_semantic::SemanticBuilder` ->
/// `oxc_transformer::Transformer::build_with_scoping` -> `oxc_codegen::Codegen`.
pub fn strip_typescript(source: &str, filename: &str) -> Result<String, Vec<CompileIssue>> {
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(filename).unwrap_or_else(|_| SourceType::ts());
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(parsed
            .diagnostics
            .into_iter()
            .map(|e| CompileIssue {
                path: "script".to_owned(),
                message: format!("script failed to parse: {e}"),
            })
            .collect());
    }

    let mut program = parsed.program;
    let semantic_ret = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .with_enum_eval(true)
        .build(&program);
    if !semantic_ret.diagnostics.is_empty() {
        return Err(semantic_ret
            .diagnostics
            .into_iter()
            .map(|e| CompileIssue {
                path: "script".to_owned(),
                message: format!("script failed semantic check: {e}"),
            })
            .collect());
    }

    let scoping = semantic_ret.semantic.into_scoping();
    let transform_options = TransformOptions::default();
    let transform_ret = Transformer::new(&allocator, Path::new(filename), &transform_options)
        .build_with_scoping(scoping, &mut program);
    if !transform_ret.diagnostics.is_empty() {
        return Err(transform_ret
            .diagnostics
            .into_iter()
            .map(|e| CompileIssue {
                path: "script".to_owned(),
                message: format!("script failed to transpile: {e}"),
            })
            .collect());
    }

    Ok(Codegen::new().build(&program).code)
}

/// Name of the async function [`compile_code_mode_function`] wraps a `codeMode` body in.
pub const CODE_MODE_ENTRY_FUNCTION: &str = "__cowork_main";

/// Wraps a `codeMode` async function body in `async function __cowork_main(tools)`, rejects
/// imports / wrapper breakout, and strips TypeScript syntax via `SemanticBuilder` + `Transformer`.
/// The result is a plain JavaScript function declaration for the psychoscript runtime.
pub fn compile_code_mode_function(code: &str) -> Result<String, String> {
    let wrapped = format!(
        "async function {CODE_MODE_ENTRY_FUNCTION}(tools: any): Promise<any> {{ \"use strict\";\n{code}\n}}"
    );
    let allocator = Allocator::default();
    let source_type = SourceType::ts();
    let parsed = Parser::new(&allocator, &wrapped, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let joined = parsed
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        if joined.to_ascii_lowercase().contains("import") {
            return Err(format!("imports are not available in code mode: {joined}"));
        }
        return Err(format!("code mode syntax error: {joined}"));
    }

    if !parsed.module_record.requested_modules.is_empty() {
        return Err("imports are not available in code mode".to_owned());
    }

    let mut program = parsed.program;
    if program.body.len() != 1
        || !matches!(
            program.body.first(),
            Some(Statement::FunctionDeclaration(_))
        )
    {
        for stmt in &program.body {
            if matches!(
                stmt,
                Statement::ImportDeclaration(_)
                    | Statement::ExportAllDeclaration(_)
                    | Statement::TSImportEqualsDeclaration(_)
            ) {
                return Err("imports are not available in code mode".to_owned());
            }
        }
        return Err("code mode body may not break out of its async function wrapper".to_owned());
    }

    let semantic_ret = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .with_enum_eval(true)
        .build(&program);
    if !semantic_ret.diagnostics.is_empty() {
        let joined = semantic_ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("code mode semantic error: {joined}"));
    }

    let scoping = semantic_ret.semantic.into_scoping();
    let transform_options = TransformOptions::default();
    let transform_ret = Transformer::new(&allocator, Path::new("codemode.ts"), &transform_options)
        .build_with_scoping(scoping, &mut program);
    if !transform_ret.diagnostics.is_empty() {
        let joined = transform_ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("code mode transform error: {joined}"));
    }

    Ok(Codegen::new().build(&program).code)
}

/// Compiles and validates a workflow TypeScript module:
/// 1. Rejects empty scripts or parse errors.
/// 2. Enforces zero external imports (both static `import`/`export ... from` and dynamic `import(...)`).
/// 3. Enforces exported `meta` and `default` value bindings.
/// 4. Runs `oxc_semantic::SemanticBuilder` + `oxc_transformer::Transformer::build_with_scoping` + `oxc_codegen::Codegen`.
/// 5. Rejects syntax and globals psychoscript would only refuse once execution reaches them.
/// 6. Lowers ES module `export` declarations into a namespace-returning async function for psychoscript.
pub fn compile_workflow_source(source: &str) -> WorkflowCompileResult {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return WorkflowCompileResult::Err {
            issues: vec![CompileIssue {
                path: "script".to_owned(),
                message: "script is empty".to_owned(),
            }],
        };
    }

    let allocator = Allocator::default();
    let source_type = SourceType::ts();
    let parsed = Parser::new(&allocator, trimmed, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let msg = parsed
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return WorkflowCompileResult::Err {
            issues: vec![CompileIssue {
                path: "script".to_owned(),
                message: format!("script failed to parse: {msg}"),
            }],
        };
    }

    let module_record = parsed.module_record;
    let mut program = parsed.program;

    let semantic_ret = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .with_enum_eval(true)
        .build(&program);
    if !semantic_ret.diagnostics.is_empty() {
        let msg = semantic_ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return WorkflowCompileResult::Err {
            issues: vec![CompileIssue {
                path: "script".to_owned(),
                message: format!("script failed to parse: {msg}"),
            }],
        };
    }

    let mut found_imports = Vec::<String>::new();
    for spec in module_record.requested_modules.keys() {
        found_imports.push(spec.as_str().to_owned());
    }
    for stmt in &program.body {
        if let Statement::TSImportEqualsDeclaration(decl) = stmt {
            let label = match &decl.module_reference {
                TSModuleReference::ExternalModuleReference(ext) => ext
                    .expression
                    .span
                    .source_text(trimmed)
                    .trim_matches(['"', '\''])
                    .to_owned(),
                _ => decl.id.name.as_str().to_owned(),
            };
            if !found_imports.contains(&label) {
                found_imports.push(label);
            }
        }
    }
    for dyn_imp in &module_record.dynamic_imports {
        let raw_arg = dyn_imp
            .module_request
            .source_text(trimmed)
            .trim()
            .trim_matches(['"', '\'']);
        let label = if raw_arg.is_empty() {
            "dynamic import()".to_owned()
        } else {
            raw_arg.to_owned()
        };
        if !found_imports.contains(&label) {
            found_imports.push(label);
        }
    }

    let has_meta_export = module_record.local_export_entries.iter().any(|entry| {
        !entry.is_type
            && entry
                .export_name
                .span()
                .is_some_and(|sp| sp.source_text(trimmed) == "meta")
    });
    let has_default_export = module_record
        .local_export_entries
        .iter()
        .any(|entry| !entry.is_type && entry.export_name.default_export_span().is_some());

    let mut issues = Vec::<CompileIssue>::new();
    if !found_imports.is_empty() {
        issues.push(CompileIssue {
            path: "imports".to_owned(),
            message: format!(
                "workflow scripts may not import anything (found: {}). Everything you need is provided as the argument to the default export.",
                found_imports.join(", ")
            ),
        });
    }
    if !has_meta_export {
        issues.push(CompileIssue {
            path: "exports.meta".to_owned(),
            message:
                "script must `export const meta = { name, description, phases }` as a pure literal"
                    .to_owned(),
        });
    }
    if !has_default_export {
        issues.push(CompileIssue {
            path: "exports.default".to_owned(),
            message: "script must `export default async function run({ agent, parallel, pipeline, phase, log, args, budget }) { ... }`".to_owned(),
        });
    }
    if !issues.is_empty() {
        return WorkflowCompileResult::Err { issues };
    }

    let scoping = semantic_ret.semantic.into_scoping();
    let transform_options = TransformOptions::default();
    let transform_ret = Transformer::new(&allocator, Path::new("workflow.ts"), &transform_options)
        .build_with_scoping(scoping, &mut program);
    if !transform_ret.diagnostics.is_empty() {
        let msg = transform_ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return WorkflowCompileResult::Err {
            issues: vec![CompileIssue {
                path: "script".to_owned(),
                message: format!("script failed to transpile: {msg}"),
            }],
        };
    }

    let leading_lines = source[..source.len() - source.trim_start().len()]
        .matches('\n')
        .count();
    let issues = unsupported_syntax_issues(&program, trimmed, leading_lines);
    if !issues.is_empty() {
        return WorkflowCompileResult::Err { issues };
    }

    let transpiled = Codegen::new().build(&program).code;
    let js = match lower_es_module_to_function(&transpiled, WORKFLOW_IMPORT_DENY_MESSAGE) {
        Ok(lowered) => lowered,
        Err(message) => {
            return WorkflowCompileResult::Err {
                issues: vec![CompileIssue {
                    path: "script".to_owned(),
                    message,
                }],
            };
        }
    };
    let mut hasher = Sha256::new();
    hasher.update(trimmed.as_bytes());
    let source_hash = HEXLOWER.encode(&hasher.finalize());

    WorkflowCompileResult::Ok { js, source_hash }
}

/// What psychoscript 0.4.0 does not support in `program` (already stripped of TypeScript), one issue
/// per kind, at its first line. psychoscript itself throws only when execution gets there, which in a
/// workflow can be after its agents have run.
///
/// Only certain failures are reported: a shadowed `Symbol`, `Reflect` or `Proxy` is the program's
/// own, `typeof Reflect` marks a program that checks before use, and `new f()` counts only when `f`
/// is a function that is never reassigned. `using` is the exception that does not throw: psychoscript
/// runs it as `const` and never disposes the value, so it is refused rather than silently ignored.
fn unsupported_syntax_issues(
    program: &Program<'_>,
    source: &str,
    leading_lines: usize,
) -> Vec<CompileIssue> {
    let semantic = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(program)
        .semantic;
    let global_name = |callee: &Expression<'_>| match callee.without_parentheses() {
        Expression::Identifier(id) if semantic.is_reference_to_global_variable(id) => {
            Some(id.name.as_str().to_owned())
        }
        _ => None,
    };
    let checked: Vec<String> = semantic
        .nodes()
        .iter()
        .filter_map(|node| match node.kind() {
            AstKind::UnaryExpression(unary) if unary.operator.is_typeof() => {
                global_name(&unary.argument)
            }
            _ => None,
        })
        .collect();

    let mut found: Vec<(u32, String)> = Vec::new();
    for node in semantic.nodes().iter() {
        let message = match node.kind() {
            AstKind::PrivateIdentifier(_) => {
                "private class members (#name) are not supported; use a regular property".to_owned()
            }
            AstKind::StaticBlock(_) => {
                "class static blocks are not supported; assign static fields instead".to_owned()
            }
            AstKind::NewTarget(_) => "new.target is not supported".to_owned(),
            AstKind::VariableDeclaration(decl) if decl.kind.is_using() => {
                "`using` declarations are not supported (the value is never disposed); use try/finally"
                    .to_owned()
            }
            AstKind::CallExpression(call)
                if global_name(&call.callee).as_deref() == Some("Symbol") =>
            {
                "Symbol(...) is not supported; only built-in symbols such as Symbol.iterator exist"
                    .to_owned()
            }
            AstKind::IdentifierReference(id)
                if matches!(id.name.as_str(), "Reflect" | "Proxy")
                    && semantic.is_reference_to_global_variable(id)
                    && !checked.iter().any(|name| name == id.name.as_str()) =>
            {
                format!("{} is not available in workflow scripts", id.name)
            }
            AstKind::NewExpression(new) if is_never_a_class(&semantic, &new.callee) => {
                let name = match new.callee.without_parentheses() {
                    Expression::Identifier(id) => id.name.as_str(),
                    _ => "function",
                };
                format!(
                    "new {name}(...) is not supported because it is a plain function; use a class, or call it and return an object"
                )
            }
            _ => continue,
        };
        found.push((node.kind().span().start, message));
    }

    found.sort();
    let mut issues = Vec::<CompileIssue>::new();
    let mut reported = Vec::<String>::new();
    for (start, message) in found {
        if reported.contains(&message) {
            continue;
        }
        let line = leading_lines
            + 1
            + source.as_bytes()[..start as usize]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count();
        issues.push(CompileIssue {
            path: "script".to_owned(),
            message: format!("line {line}: {message}"),
        });
        reported.push(message);
    }
    issues
}

/// Whether `callee` is certainly a plain or arrow function, which psychoscript cannot construct.
fn is_never_a_class(semantic: &Semantic<'_>, callee: &Expression<'_>) -> bool {
    let is_function = |value: &Expression<'_>| {
        matches!(
            value.without_parentheses(),
            Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_)
        )
    };
    let Expression::Identifier(id) = callee.without_parentheses() else {
        return is_function(callee);
    };
    let scoping = semantic.scoping();
    let Some(symbol) = scoping.get_reference(id.reference_id()).symbol_id() else {
        return false;
    };
    if scoping.symbol_is_mutated(symbol) || !scoping.symbol_redeclarations(symbol).is_empty() {
        return false;
    }
    match semantic.symbol_declaration(symbol).kind() {
        AstKind::Function(_) => true,
        AstKind::VariableDeclarator(declarator) => {
            matches!(declarator.id, BindingPattern::BindingIdentifier(_))
                && declarator.init.as_ref().is_some_and(is_function)
        }
        _ => false,
    }
}

/// Name of the async function wrapping lowered ES modules for psychoscript execution.
pub(crate) const MODULE_ENTRY_FUNCTION: &str = "__cowork_module";

pub(crate) const WORKFLOW_IMPORT_DENY_MESSAGE: &str = "imports are not available in workflow scripts; everything you need is the argument to the default export";

pub(crate) const ISOLATED_IMPORT_DENY_MESSAGE: &str =
    "imports are not available in isolated scripts";

/// Lowers ES module `export` syntax in already-transpiled JavaScript into a single
/// `async function __cowork_module()` returning a null-prototype namespace object, rejecting any
/// static or dynamic imports.
pub(crate) fn lower_es_module_to_function(
    js: &str,
    import_deny_message: &str,
) -> Result<String, String> {
    lower_or_validate_module(js, import_deny_message, false)
}

/// Validates workflow JavaScript and (if it still contains top-level ES module `export` syntax)
/// lowers it into `async function __cowork_module()`. Accepts the already-lowered single-function
/// output of [`compile_workflow_source`] without double-wrapping, while still rejecting static or
/// dynamic imports and wrapper breakout attempts.
pub(crate) fn prepare_workflow_module_js(js: &str) -> Result<String, String> {
    lower_or_validate_module(js, WORKFLOW_IMPORT_DENY_MESSAGE, true)
}

fn lower_or_validate_module(
    js: &str,
    import_deny_message: &str,
    allow_prebuilt: bool,
) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, js, SourceType::mjs()).parse();
    if !parsed.diagnostics.is_empty() {
        let msg = parsed
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("script failed to parse: {msg}"));
    }

    let mut found_imports = Vec::<String>::new();
    for spec in parsed.module_record.requested_modules.keys() {
        found_imports.push(spec.as_str().to_owned());
    }
    for dyn_imp in &parsed.module_record.dynamic_imports {
        let raw_arg = dyn_imp
            .module_request
            .source_text(js)
            .trim()
            .trim_matches(['"', '\'']);
        let label = if raw_arg.is_empty() {
            "dynamic import()".to_owned()
        } else {
            raw_arg.to_owned()
        };
        if !found_imports.contains(&label) {
            found_imports.push(label);
        }
    }
    for stmt in &parsed.program.body {
        if matches!(
            stmt,
            Statement::ImportDeclaration(_)
                | Statement::ExportAllDeclaration(_)
                | Statement::ExportFromDeclaration(_)
                | Statement::TSImportEqualsDeclaration(_)
        ) && found_imports.is_empty()
        {
            found_imports.push("import".to_owned());
        }
    }
    if !found_imports.is_empty() {
        return Err(format!(
            "{import_deny_message} ({})",
            found_imports.join(", ")
        ));
    }

    if allow_prebuilt && is_prebuilt_module_wrapper(&parsed.program.body) {
        return Ok(js.to_owned());
    }

    lower_parsed_module_to_function(js, &parsed.program.body)
}

fn is_prebuilt_module_wrapper(body: &[Statement<'_>]) -> bool {
    match body {
        [Statement::FunctionDeclaration(func)] => {
            func.r#async
                && !func.generator
                && func.body.is_some()
                && func
                    .id
                    .as_ref()
                    .is_some_and(|id| id.name.as_str() == MODULE_ENTRY_FUNCTION)
                && func.params.items.is_empty()
                && func.params.rest.is_none()
        }
        [Statement::VariableDeclaration(decl)]
            if decl.kind == VariableDeclarationKind::Const
                && let [declarator] = decl.declarations.as_slice()
                && let BindingPattern::BindingIdentifier(binding) = &declarator.id
                && binding.name.as_str() == MODULE_ENTRY_FUNCTION
                && let Some(Expression::CallExpression(call)) = &declarator.init
                && let [Argument::StaticMemberExpression(arg_member)] =
                    call.arguments.as_slice()
                && let Expression::Identifier(obj) = &arg_member.object
                && obj.name.as_str() == "Object"
                && arg_member.property.name.as_str() == "create"
                && let Expression::ArrowFunctionExpression(arrow) =
                    call.callee.without_parentheses()
                && !arrow.r#async
                && arrow.params.rest.is_none()
                && let [param] = arrow.params.items.as_slice()
                && param.initializer.is_none()
                && matches!(param.pattern, BindingPattern::BindingIdentifier(_))
                && let ArrowFunctionBody::FunctionExpression(func) = &arrow.body
                && func.r#async
                && !func.generator
                && func.body.is_some()
                && func
                    .id
                    .as_ref()
                    .is_some_and(|id| id.name.as_str() == MODULE_ENTRY_FUNCTION)
                && func.params.items.is_empty()
                && func.params.rest.is_none() =>
        {
            true
        }
        _ => false,
    }
}

fn lower_parsed_module_to_function(js: &str, body: &[Statement<'_>]) -> Result<String, String> {
    let unescaped = unescape_js_unicode_escapes(js);
    let create_ident = fresh_ident("__cowork_create", js, &unescaped);
    let ns_ident = fresh_ident("__cowork_ns", js, &unescaped);
    let default_ident = fresh_ident("__cowork_default", js, &unescaped);

    let mut exports: Vec<(String, String)> = Vec::new();
    let mut rewritten = String::with_capacity(js.len() + 128);
    let mut cursor = 0usize;

    for stmt in body {
        let replacement = match stmt {
            Statement::ExportDeclaration(export_decl) => match &export_decl.declaration {
                Declaration::VariableDeclaration(var_decl) => {
                    let mut names = Vec::new();
                    for declarator in &var_decl.declarations {
                        collect_binding_names(&declarator.id, &mut names);
                    }
                    for name in names {
                        exports.push((name.clone(), name));
                    }
                    let text = var_decl.span.source_text(js);
                    if text.trim_end().ends_with(';') {
                        text.to_owned()
                    } else {
                        format!("{text};")
                    }
                }
                Declaration::FunctionDeclaration(func) => {
                    if let Some(id) = &func.id {
                        let name = id.name.as_str().to_owned();
                        exports.push((name.clone(), name));
                    }
                    func.span.source_text(js).to_owned()
                }
                Declaration::ClassDeclaration(class) => {
                    if let Some(id) = &class.id {
                        let name = id.name.as_str().to_owned();
                        exports.push((name.clone(), name));
                    }
                    class.span.source_text(js).to_owned()
                }
                other if other.is_type() => String::new(),
                _ => return Err("unsupported export declaration in module".to_owned()),
            },
            Statement::ExportNamedDeclaration(named) => {
                if !named.export_kind.is_type() {
                    for spec in &named.specifiers {
                        if spec.export_kind.is_type() {
                            continue;
                        }
                        let local = match &spec.local {
                            ModuleExportName::IdentifierName(id) => id.name.as_str(),
                            ModuleExportName::IdentifierReference(id) => id.name.as_str(),
                            ModuleExportName::StringLiteral(_) => {
                                return Err("string-literal local export names are not supported"
                                    .to_owned());
                            }
                        };
                        let exported = spec.exported.name();
                        exports.push((exported.as_str().to_owned(), local.to_owned()));
                    }
                }
                String::new()
            }
            Statement::ExportDefaultDeclaration(export_default) => {
                match &export_default.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                        let text = func.span.source_text(js);
                        if let Some(id) = &func.id {
                            exports.push(("default".to_owned(), id.name.as_str().to_owned()));
                            text.to_owned()
                        } else {
                            exports.push(("default".to_owned(), default_ident.clone()));
                            format!("const {default_ident} = {text};")
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                        let text = class.span.source_text(js);
                        if let Some(id) = &class.id {
                            exports.push(("default".to_owned(), id.name.as_str().to_owned()));
                            text.to_owned()
                        } else {
                            exports.push(("default".to_owned(), default_ident.clone()));
                            format!("const {default_ident} = {text};")
                        }
                    }
                    ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => String::new(),
                    other => {
                        let text = other.span().source_text(js);
                        exports.push(("default".to_owned(), default_ident.clone()));
                        format!("const {default_ident} = ({text});")
                    }
                }
            }
            Statement::TSExportAssignment(_) | Statement::TSNamespaceExportDeclaration(_) => {
                return Err("unsupported TypeScript export declaration".to_owned());
            }
            _ => continue,
        };

        let span = stmt.span();
        let start = span.start as usize;
        let end = span.end as usize;
        rewritten.push_str(&js[cursor..start]);
        rewritten.push_str(&replacement);
        cursor = end;
    }
    rewritten.push_str(&js[cursor..]);

    let mut out = String::with_capacity(rewritten.len() + exports.len() * 48 + 160);
    out.push_str("const ");
    out.push_str(MODULE_ENTRY_FUNCTION);
    out.push_str(" = ((");
    out.push_str(&create_ident);
    out.push_str(") => async function ");
    out.push_str(MODULE_ENTRY_FUNCTION);
    out.push_str("() {\n\"use strict\";\n");
    out.push_str(&rewritten);
    out.push_str("\nconst ");
    out.push_str(&ns_ident);
    out.push_str(" = ");
    out.push_str(&create_ident);
    out.push_str("(null);\n");
    for (exported, local) in exports {
        let key_json = serde_json::to_string(&exported)
            .map_err(|e| format!("failed encoding export name: {e}"))?;
        out.push_str(&ns_ident);
        out.push('[');
        out.push_str(&key_json);
        out.push_str("] = ");
        out.push_str(&local);
        out.push_str(";\n");
    }
    out.push_str("return ");
    out.push_str(&ns_ident);
    out.push_str(";\n})(Object.create);\n");
    Ok(out)
}

fn collect_binding_names(pattern: &BindingPattern<'_>, out: &mut Vec<String>) {
    match pattern {
        BindingPattern::BindingIdentifier(id) => out.push(id.name.as_str().to_owned()),
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_binding_names(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in arr.elements.iter().flatten() {
                collect_binding_names(elem, out);
            }
            if let Some(rest) = &arr.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            collect_binding_names(&assign.left, out);
        }
    }
}

/// Decodes JS `\uXXXX` and `\u{X..X}` escapes so `fresh_ident` cannot collide with
/// Unicode-escaped identifiers (e.g. `\u005f_cowork_ns`).
fn unescape_js_unicode_escapes(src: &str) -> String {
    if !src.contains("\\u") {
        return String::new();
    }
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'u' {
            if i + 2 < bytes.len() && bytes[i + 2] == b'{' {
                if let Some(rel_end) = bytes[i + 3..].iter().position(|&b| b == b'}') {
                    let hex_str = &src[i + 3..i + 3 + rel_end];
                    if (1..=6).contains(&hex_str.len())
                        && let Ok(code) = u32::from_str_radix(hex_str, 16)
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                        i += 4 + rel_end;
                        continue;
                    }
                }
            } else if i + 6 <= bytes.len()
                && let Some(hex_str) = src.get(i + 2..i + 6)
                && let Ok(code) = u32::from_str_radix(hex_str, 16)
                && let Some(ch) = char::from_u32(code)
            {
                out.push(ch);
                i += 6;
                continue;
            }
        }
        let ch = src[i..].chars().next().expect("valid UTF-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn fresh_ident(base: &str, raw: &str, unescaped: &str) -> String {
    if !raw.contains(base) && !unescaped.contains(base) {
        return base.to_owned();
    }
    let mut suffix = 0usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !raw.contains(&candidate) && !unescaped.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowers_exports_without_collisions_and_preserves_prebuilt_wrapper() {
        let src = r#"
            const __cowork_ns = 1;
            const __cowork_default = 2;
            export const { a, b: c = 3, ...rest } = { a: 1, b: 2, d: 4 };
            const helper = () => __cowork_ns + __cowork_default;
            export { helper as runHelper };
            export default async function () { return [a, c, rest, helper]; }
        "#;
        let lowered = lower_es_module_to_function(src, ISOLATED_IMPORT_DENY_MESSAGE)
            .expect("lower should succeed");
        assert!(!lowered.contains("export "));
        assert!(lowered.contains("__cowork_ns_0"));
        assert!(lowered.contains("__cowork_default_0"));
        assert!(lowered.contains(r#"__cowork_ns_0["runHelper"] = helper;"#));
        assert!(lowered.contains(r#"__cowork_ns_0["default"] = __cowork_default_0;"#));

        // Idempotent when already lowered.
        let prepared = prepare_workflow_module_js(&lowered).expect("prepare prebuilt");
        assert_eq!(prepared, lowered);

        // Rejects breakout and dynamic imports.
        assert!(prepare_workflow_module_js("} evil(); {").is_err());
        assert!(prepare_workflow_module_js("export default await import('node:fs');").is_err());
    }

    #[test]
    fn captures_object_create_outside_module_and_avoids_unicode_escape_collisions() {
        let shadowed = "const Object = null;\nexport default 1;\n";
        let lowered = prepare_workflow_module_js(shadowed).expect("lower shadowed Object");
        assert!(lowered.contains("__cowork_create(null)"));
        assert!(lowered.ends_with("})(Object.create);\n"));
        assert!(!lowered.contains("= Object.create(null)"));
        assert_eq!(prepare_workflow_module_js(&lowered).unwrap(), lowered);

        let escaped = "const \\u005f_cowork_ns = 1;\nconst \\u{5f}_cowork_create = 2;\nexport default \\u005f_cowork_ns + \\u{5f}_cowork_create;\n";
        let lowered_escaped = prepare_workflow_module_js(escaped).expect("lower escaped idents");
        assert!(lowered_escaped.contains("const __cowork_ns_0 = __cowork_create_0(null);"));

        // Forged wrapper with non-Object.create arg or default initializer is not accepted as prebuilt.
        let forged = "const __cowork_module = ((c = evil()) => async function __cowork_module() { return c; })(Object.create);";
        let rewrapped = prepare_workflow_module_js(forged).expect("rewrap forged");
        assert_ne!(rewrapped, forged);
    }

    fn compile_issues(module: &str) -> Vec<String> {
        let source = format!(
            "\n\nexport const meta = {{ name: 'a', description: 'b', phases: ['c'] }};\n{module}"
        );
        match compile_workflow_source(&source) {
            WorkflowCompileResult::Ok { .. } => Vec::new(),
            WorkflowCompileResult::Err { issues } => {
                issues.into_iter().map(|issue| issue.message).collect()
            }
        }
    }

    /// Each rejected program really fails in psychoscript (`using` fails by never disposing), so
    /// an engine upgrade that adds support shows up here.
    #[tokio::test]
    async fn rejects_only_syntax_the_engine_cannot_run() {
        let rejected = [
            (
                "class A { #x = 1; get() { return this.#x; } } return new A().get();",
                "#name",
            ),
            (
                "class A { #m() { return 1; } get() { return this.#m(); } } return new A().get();",
                "#name",
            ),
            (
                "class A { static has(o) { return #x in o; } #x = 1; } return A.has(1);",
                "#name",
            ),
            (
                "class A { static { this.x = 1; } } return A.x;",
                "static blocks",
            ),
            (
                "function f() { return new.target; } return f();",
                "new.target",
            ),
            ("return typeof Symbol('x');", "Symbol(...)"),
            ("return (Symbol)();", "Symbol(...)"),
            ("return Reflect.ownKeys({ a: 1 });", "Reflect"),
            ("return new Proxy({}, {});", "Proxy"),
            (
                "function P() { this.x = 1; } return new P().x;",
                "new P(...)",
            ),
            (
                "const P = function () { this.x = 1; }; return new P().x;",
                "new P(...)",
            ),
            (
                "const P: any = (() => {}) as any; return new P();",
                "new P(...)",
            ),
            (
                "return new (function () { this.x = 1; })().x;",
                "new function(...)",
            ),
        ];
        for (body, expected) in rejected {
            let module = format!("export default async function run() {{\n{body}\n}}");
            let issues = compile_issues(&module);
            assert_eq!(issues.len(), 1, "{body}: {issues:?}");
            assert!(issues[0].contains(expected), "{body}: {issues:?}");
            assert!(issues[0].starts_with("line 5: "), "{body}: {issues:?}");
            let run = crate::realm::eval_isolated_module(&module, Default::default()).await;
            assert!(run.is_err(), "the engine now runs {body}: {run:?}");
        }

        let module = "export default async function run() {\nlet done = 0;\n{ using x = { [Symbol.dispose]() { done = 1; } }; }\nreturn done;\n}";
        let issues = compile_issues(module);
        assert!(
            issues.len() == 1 && issues[0].contains("`using`"),
            "{issues:?}"
        );
        let run = crate::realm::eval_isolated_module(module, Default::default())
            .await
            .expect("using runs as const");
        assert_eq!(run.value, serde_json::json!(0), "the engine now disposes");
    }

    #[tokio::test]
    async fn accepts_shadowed_names_guards_types_and_uncertain_constructors() {
        for body in [
            "const Symbol = (x) => x; return Symbol(1);",
            "return ((Proxy, Reflect) => Proxy + Reflect.a)(0, { a: 1 });",
            "return typeof Reflect === 'undefined' ? 1 : Reflect.ownKeys({}).length;",
            "return [...{ *[Symbol.iterator]() { yield 1; } }][0];",
            "class P { x = 1; static y = 2; } return new P().x;",
            "const P = class { x = 1; }; return new P().x;",
            "function make() { return class { x = 1; }; } const P = make(); return new P().x;",
            "let P: any = function () {}; P = class { x = 1; }; return new P().x;",
            "function f() { return 9; } { class f { x = 1; } return new f().x; }",
            "class P { private x = 1; get() { return this.x; } } return new P().get();",
            "type T = Reflect; let t: Proxy | undefined; return 1;",
            "return { using: 1 }.using;",
        ] {
            let module = format!("export default async function run() {{\n{body}\n}}");
            assert_eq!(compile_issues(&module), Vec::<String>::new(), "{body}");
            let run = crate::realm::eval_isolated_module(&module, Default::default()).await;
            assert_eq!(
                run.unwrap_or_else(|e| panic!("{body}: {e}")).value,
                serde_json::json!(1),
                "{body}"
            );
        }
        // Declared for the type checker only, so nothing of it is left to run.
        assert_eq!(
            compile_issues(
                "declare class A { #x: number }\nexport default async function run() {}"
            ),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn evaluates_shadowed_object_and_escaped_identifiers_at_runtime() {
        let res = crate::realm::eval_isolated_module(
            "const Object = null; export default 1;",
            crate::realm::VmEvalOptions::default(),
        )
        .await
        .expect("shadowed Object should evaluate cleanly");
        assert_eq!(res.value, serde_json::json!(1));

        let res2 = crate::realm::eval_isolated_module(
            "const \\u005f_cowork_ns = 41; export default \\u005f_cowork_ns + 1;",
            crate::realm::VmEvalOptions::default(),
        )
        .await
        .expect("unicode-escaped __cowork_ns should evaluate cleanly");
        assert_eq!(res2.value, serde_json::json!(42));
    }
}
