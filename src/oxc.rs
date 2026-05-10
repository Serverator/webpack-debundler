use std::{borrow::Cow, collections::{HashMap, HashSet}};

use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, MemberExpression};
use oxc_codegen::{Codegen, CodegenOptions};
use oxc_parser::Parser;
use oxc_semantic::{Semantic, SemanticBuilder, SemanticBuilderReturn, SymbolFlags};
use oxc_span::SourceType;
use oxc_traverse::Traverse;

pub fn unresolved_references(code: &str) -> HashSet<String> {
	let allocator = Allocator::default();

	let source_type = SourceType::mjs();

	let ret = Parser::new(&allocator, code, source_type).parse();

 	let semantic_ret = SemanticBuilder::new()
  		.with_check_syntax_error(true)
        .build(&ret.program);
    let semantic = semantic_ret.semantic;

    let mut global_arguments: HashSet<&str> = HashSet::new();

    global_arguments.extend(javascript_globals::GLOBALS.entries().map(|x| x.0));
    global_arguments.extend(javascript_globals::GLOBALS_BROWSER.keys());
    global_arguments.extend(javascript_globals::GLOBALS_NODE.keys());
    global_arguments.extend(javascript_globals::GLOBALS_BUILTIN.keys());
    global_arguments.extend(["nw", "arguments"]);

    global_arguments.remove("Observable");

    let missing_imports: HashSet<String> = semantic
        .scoping()
        .root_unresolved_references()
        .keys()
        .map(|name| name.to_string())
        .filter(|name| !global_arguments.contains(name.as_str()))
        .collect();

    missing_imports
}

pub fn is_global(definition: &str) -> bool {
	let mut global_arguments: HashSet<&str> = HashSet::new();
	
	global_arguments.extend(javascript_globals::GLOBALS.entries().map(|x| x.0));
    global_arguments.extend(javascript_globals::GLOBALS_BROWSER.keys());
    global_arguments.extend(javascript_globals::GLOBALS_NODE.keys());
    global_arguments.extend(javascript_globals::GLOBALS_BUILTIN.keys());
    global_arguments.extend(["nw", "arguments", "enum"]);

    global_arguments.iter().any(|x| *x == definition)
}


pub fn references_used(code: &str, refs: &HashSet<String>) -> HashSet<String> {
	let allocator = Allocator::default();

	let source_type = SourceType::mjs();

	let ret = Parser::new(&allocator, code, source_type).parse();

 	let semantic_ret = SemanticBuilder::new()
  		.with_check_syntax_error(true)
        .build(&ret.program);
    let semantic = semantic_ret.semantic;

    let mut result = HashSet::new();

    for reference in refs.iter() {
        let root_scope_id = semantic.scoping().root_scope_id();
        let ref_cow: Cow<'_, str> = Cow::Borrowed(&reference);
        if let Some(symbol_id) = semantic.scoping().find_binding(root_scope_id, oxc_str::Ident::from_cow_in(&ref_cow, &allocator)) {

            let is_used = semantic.scoping().get_resolved_references(symbol_id).next().is_some();

            if !is_used {
           		result.insert(reference.clone());
            }
        }
    }

    result
}

pub fn references_declared(code: &str, refs: &HashSet<String>) -> HashSet<String> {
    let allocator = Allocator::default();

    let source_type = SourceType::default().with_script(true);
    let ret = Parser::new(&allocator, code, source_type).parse();
    let semantic = SemanticBuilder::new().build(&ret.program).semantic;

    let scoping = semantic.scoping();
    let root_scope_id = scoping.root_scope_id();

    let mut found_at_root = HashSet::new();

    for reference in refs {
    	let ref_cow: Cow<'_, str> = Cow::Borrowed(&reference);
     	let ident = oxc_str::Ident::from_cow_in(&ref_cow, &allocator);

        if let Some(_symbol_id) = scoping.find_binding(root_scope_id, ident) {
            found_at_root.insert(reference.to_string());
        }
    }

    found_at_root
}

pub fn prettify(code: &str) -> String {
	let allocator = Allocator::default();
	let source_type = SourceType::mjs();
	let ret = Parser::new(&allocator, code, source_type).parse();

    let formatted = Codegen::new()
        .build(&ret.program);

    formatted.code
}

pub fn has_definition(code: &str, definition: &str) -> bool {
	let allocator = Allocator::default();
	let source_type = SourceType::mjs();
	let ret = Parser::new(&allocator, code, source_type).parse();

   	let semantic = SemanticBuilder::new().build(&ret.program).semantic;
    
    semantic.scoping().symbol_names().any(|x| x == definition)
}

/// Returns list of exportable bindings, such as variables, classes or functions
pub fn bindings(code: &str) -> HashSet<String> {
	let allocator = Allocator::default();
	let source_type = SourceType::mjs();
	let ret = Parser::new(&allocator, code, source_type).parse();

 	let semantic = SemanticBuilder::new()
        .build(&ret.program)
        .semantic;

    let root_scope_id = semantic.scoping().root_scope_id();

    semantic.scoping()
    	.get_bindings(root_scope_id)
    	.into_iter()
     	.filter(|(_name, symbol_id)| {
         	let flags = semantic.scoping().symbol_flags(**symbol_id);

         	!flags.intersects(SymbolFlags::Import) 
     	})
     	.map(|x| x.0.to_string())
      	.collect()
}