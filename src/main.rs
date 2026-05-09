use std::{borrow::Cow, collections::{HashMap, HashSet}, io::Write, path::{Path, PathBuf}, str::FromStr};

use itertools::Itertools;
use rand::random;
use rayon::iter::{IntoParallelRefMutIterator, ParallelIterator};
use regex::Regex;
use regex::RegexSet;

#[derive(Default, Debug, Clone)]
pub struct ModuleExport {
	pub obfuscated_name: Option<String>,
	pub definition: String
}

#[derive(Default, Debug, Clone)]
pub struct ModuleImport {
	pub module_id: u32,
	pub original_definition: String,
	pub imported_definitions: HashSet<String>
}

#[derive(Default, Debug, Clone, Hash, PartialEq, Eq)]
pub struct FileImport {
	pub file_id: Uuid,
	pub import_name: String,
}


#[derive(Default, Debug, Clone)]
pub struct Module {
	/// Module id
	pub id: u32,
	/// Does this module have multiple files
	pub multifile: bool,
	///  Source code of the module
	pub code: String,
	/// Explicit exports used in other modules
	pub cross_module_exports: Vec<ModuleExport>,
	/// Explicit imports from other modules
	pub cross_module_imports: Vec<ModuleImport>,
	/// All the references, declared in the module. May be used by other files in the module
	pub declared_references: HashSet<String>,
	/// All import definitions without specifying the file
	pub all_import_definitions: HashSet<String>,
}

#[derive(Default, Debug, Clone)]
pub struct File {
	/// File id, randomly generated at creation
	pub id: Uuid, 
	/// Module id
	pub module_id: u32,
	/// Relative file path to root
	pub path: PathBuf,
	/// File name (with extension)
	pub file_name: String,
	/// Source code of this file
	pub code: String,


	pub exports: HashSet<String>,
	
	pub imports: HashSet<FileImport>,
	
	/// All the references, declared in the file. May be used by other files in the module
	pub declared_references: HashSet<String>,
	/// All unresolved references from this file. Both cross-module and module references
	pub unresolved_references: HashSet<String>,
}

fn main() {

	// Regexes
	let external_module_re = Regex::new(r"// EXTERNAL MODULE: (.*?)(?: \+ (\d+) modules)?\s+.*?__webpack_require__\((\d+)\);").unwrap();
	let export_block_re = Regex::new(r"(?s)__webpack_require__\.d\(__webpack_exports__,\s*\{(.*?)\}\);").unwrap();
    let export_def_re = Regex::new(r#"(?m)^\s*([a-zA-Z0-9_$]+):\s*\(\)\s*=>\s*\(\/\*\s*binding\s*\*\/\s*([a-zA-Z0-9_$]+)\)"#).unwrap();
    let unused_export_re = Regex::new(r"(?m)^(?:// UNUSED EXPORTS:|/\* unused harmony exports)\s*(.*?)(?:\s*\*/|$)").unwrap();
    let import_def_re = Regex::new(r"var\s+([a-zA-Z0-9_$]+)\s*=\s*__webpack_require__\((\d+)\);").unwrap();
    let source_map_re = Regex::new(r"//# sourceMappingURL=(.*)$").unwrap();
    let module_split_re = Regex::new(r"(?m)^;// CONCATENATED MODULE: (.*)$").unwrap();

    let bundle = std::fs::read_to_string("./bundle.js").unwrap();
    
	let mut id_to_path = HashMap::new();

	// Extract file paths for single-file modules
	for caps in external_module_re.captures_iter(&bundle) {
    	let path = PathBuf::from_str(caps[1].trim_start_matches("../")).unwrap();
    	let count = caps.get(2).and_then(|x| x.as_str().parse::<u32>().ok());
    	let id = caps[3].parse::<u32>().unwrap();

     	if count.is_none() {
      		id_to_path.insert(id, path);
      	}
	}
	
	// Cleanup useless webpack clutter
	let bundle = bundle.lines()
		.filter(|x| !x.starts_with("/****"))
		.map(|x| if x.contains("window.g.") { ";" } else { x })
		.map(|x| x.trim_start_matches("/* harmony export */").trim())
		.map(|x| x.trim_start_matches("/* harmony import */").trim())
		.map(|x| x.trim_start())
		.join("\n");

	// Insert module data into hashmap
	let mut modules = HashMap::new();
	for i in bundle.split("/***/ })").map(|x| x.trim_start_matches(',').trim()) {
		let num = i.lines().next().unwrap().trim_start_matches("/***/").trim_end_matches(':').trim();
		let id = num.parse::<u32>().ok().unwrap_or(0);

		// Get code part of the module
		let code = i.lines().filter(|x| !x.starts_with("/***/")).join("\n");

		// Get cross-module export declarations
		let mut cross_module_exports = Vec::new();
		for block in export_block_re.captures_iter(&code) {
			for export in export_def_re.captures_iter(&block[1]) {
				let export = ModuleExport {
					obfuscated_name: Some(export[1].to_string()),
					definition: export[2].to_string()
				};
				cross_module_exports.push(export);
			}
		}

		// Add unused export declarations
		for unused_exports in unused_export_re.captures_iter(&code) {
			let bindings = unused_exports[1]
            	.split(',')
            	.map(|s| s.trim())
            	.filter(|s| !s.is_empty())
            	.map(|x| ModuleExport { definition: x.to_string(), ..Default::default() });

			cross_module_exports.extend(bindings);
		}

		// Get all croll-module imports
		let mut cross_module_imports = Vec::new();
		for import in import_def_re.captures_iter(&code) {
			let import = ModuleImport {
				module_id: import[2].parse().unwrap(),
				original_definition: import[1].to_string(),
				imported_definitions: HashSet::new()
			};

			cross_module_imports.push(import);
		}

		cross_module_imports.sort_by_key(|x| x.module_id);

		// Get exported variables that may be used in other module files
		let variables = top_level_variables(&code);

		let module = Module {
			id,
			multifile: code.contains("CONCATENATED MODULE"),
			code,
			cross_module_exports,
			cross_module_imports,
			declared_references: variables,
			..Default::default()
		};

		modules.insert(id, module);
	}

	// Rename references from imports to name from the comment
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		for import in module.cross_module_imports.iter_mut() {
			let pattern = format!(r"\b{}\s*/\*\s*\.?(.*?)\s*\*/\s*.([a-zA-Z0-9_$]{{1,2}})", regex::escape(&import.original_definition));
			let re = Regex::new(&pattern).unwrap();

			module.code = re.replace_all(&module.code, |caps: &regex::Captures| {
				import.imported_definitions.insert(caps[1].to_string());
				module.all_import_definitions.insert(caps[1].to_string());
				caps[1].to_string()
			}).to_string();

			// Fix when "OS" reference is used with no comment. Very janky, but works at least.
			let pattern = format!(r"\b{}.(OS)", regex::escape(&import.original_definition));
			let re = Regex::new(&pattern).unwrap();

			module.code = re.replace_all(&module.code, |caps: &regex::Captures| {
				import.imported_definitions.insert(caps[1].to_string());
				module.all_import_definitions.insert(caps[1].to_string());
				caps[1].to_string()
			}).to_string();
		}
	});

	

	// Cleanup existing imports/exports from files 
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		module.code = export_block_re.replace_all(&module.code, "").to_string();
		module.code = module.code.replace("window.require && __webpack_require__(79896)", "window.require(\"fs\")");
		module.code = module.code.lines()
			.filter(|x| !x.contains("__webpack_require__"))
			.filter(|x| !x.contains("unused harmony export"))
			.join("\n");
	});

	// Split modules into files
	let mut files = HashMap::new();
	for module in modules.values() {
		// Module is single file
		if !module.multifile {
			let mut path = id_to_path.get(&module.id).cloned();
			let mut name = path.as_ref().map(|x| x.file_name().unwrap().to_string_lossy().to_string());

			if name.is_none() && let Some(cap) = source_map_re.captures(&module.code) {
				name = cap.get(1).map(|x| x.as_str().trim_end_matches(".map").to_string())
			}

			if name.is_none() {
				name = Some(module.id.to_string() + ".js");
			}

			let name = name.unwrap();

			if path.is_none() {
				path = Some(PathBuf::from_str("terra/js/unknown").unwrap().join(&name))
			}

			let path = path.unwrap();

			let file_id = uuid::Uuid::new_v4();

			let file = File {
				id: file_id,
				module_id: module.id,
				path,
				file_name: name,
				code: module.code.clone(),
				declared_references: module.declared_references.clone(),
				..Default::default()
			};

			files.insert(file_id, file);
			continue;
		}

		// Module is multiple files, so we split them
		let matches: Vec<_> = module_split_re.find_iter(&module.code).collect();

		for i in 0..matches.len() {
			let current_match = matches[i];
			
   			// Extract the path from the current marker
        	let caps = module_split_re.captures(current_match.as_str()).unwrap();
        	let path = PathBuf::from_str(caps[1].trim_start_matches("../")).unwrap();
				
        	// The code starts right after this match
        	let code_start = current_match.end();
				
        	// The code ends where the NEXT match starts, or at the end of the giant string
        	let code_end = if i + 1 < matches.len() {
            	matches[i + 1].start()
        	} else {
            	module.code.len()
        	};

         	let code = &module.code[code_start..code_end];

          	let name = path.file_name().unwrap().to_string_lossy().to_string();

           	let variables = top_level_variables(&code);

            let file_id = uuid::Uuid::new_v4();

         	let file = File {
          		id: file_id,
				module_id: module.id,
				path: path,
				file_name: name,
				code: code.to_string(),
				declared_references: variables,
				..Default::default()
			};
          	files.insert(file_id, file);
		}
	}

	// Fill file info with unresolved references
	files.par_iter_mut().map(|x| x.1).for_each(|file| {
		file.unresolved_references = unresolved_references(&file.code);
	});

	// Set list of exports for cross-module exports
	files.par_iter_mut().map(|x| x.1).for_each(|file| {
		let Some(module) = modules.get(&file.module_id) else {
			print!("NO MODULE");
			return;
		};

		file.exports = module.cross_module_exports.iter().map(|x| &x.definition).filter(|x| file.declared_references.contains(*x)).cloned().collect();
	});

	let temp_file_list = files.clone();
	// Set list of cross-module imports per file
	files.par_iter_mut().map(|x| x.1).for_each(|file| {
		let Some(module) = modules.get(&file.module_id) else {
			print!("NO MODULE");
			return;
		};

		let mut found_referenes = HashSet::new();
		// Cross-module imports
		for import in file.unresolved_references.iter() {
			for module_import in module.cross_module_imports.iter().filter(|x| x.imported_definitions.contains(import)) {
				
				let mut found = false;
				for other_file in temp_file_list.iter().map(|x| x.1).filter(|x| module_import.module_id == x.module_id && x.id != file.id) {
					
					if other_file.exports.contains(import) {
						// Found
						found_referenes.insert(import.clone());
						file.imports.insert(FileImport { file_id: other_file.id, import_name: import.clone() } );
						if found {
							println!("Already found cross-module import '{import}' for module file {} {}!", file.file_name, file.module_id);
						}
						found = true;
					}

				}
				
				if !found {
					println!("Not found cross-module import '{import}' for module file {} {}!", file.file_name, file.module_id);
				}
			}
		}

		// Module imports
		for import in file.unresolved_references.difference(&found_referenes) {
			let mut found = false;
			for other_file in temp_file_list.iter().map(|x| x.1).filter(|x| x.module_id == file.module_id && x.id != file.id) {
				if other_file.declared_references.contains(import) {
					// Found
					file.imports.insert(FileImport { file_id: other_file.id, import_name: import.clone() } );

					if found {
						println!("Already found module import '{import}' for module file {} {}!", file.file_name, file.module_id);
					}
					found = true;
				}
			}
			
			if !found {
				println!("Not found module import '{import}' for module file {} {}!", file.file_name, file.module_id);
			}
		}
	});

	// Set list of exports for other exports
	let temp_file_list = files.clone();
	files.par_iter_mut().map(|x| x.1).for_each(|file| {
		let Some(module) = modules.get(&file.module_id) else {
			print!("NO MODULE");
			return;
		};

		for other_file in temp_file_list.values().filter(|x| x.id != file.id).flat_map(|x| x.imports.iter()).filter(|x| x.file_id == file.id) {
			file.exports.insert(other_file.import_name.clone());
		}
	});

	let temp_file_list = files.clone();
	// Append needed imports, exports
	files.par_iter_mut().map(|x| x.1).for_each(|file| {
		let mut used_imports: HashSet<String> = HashSet::new();
		
		let Some(module) = modules.get(&file.module_id) else {
			print!("NO MODULE");
			return;
		};

		let mut used_imports = file.imports.iter().collect_vec();
		used_imports.sort_by_key(|x| x.file_id);

		// Add import lines
		for imports in used_imports.chunk_by(|a, b| a.file_id == b.file_id) {
			let id = imports.first().unwrap().file_id;

			if let Some(other_file) = temp_file_list.get(&id) {
				let import_names = imports.iter().map(|x| &x.import_name).cloned().collect_vec();

				if !import_names.is_empty() {

					if false {
						file.code.insert_str(0, &format!("var {{ {} }} = require('./{}');\n", import_names.join(", "), other_file.path.components().skip(1).collect::<PathBuf>().to_string_lossy()));
						
					} else {
						let count = file.path.components().count() - 3;
						
						file.code.insert_str(0, &format!("var {{ {} }} = require('./{}{}');\n", import_names.join(", "), "../".repeat(count), other_file.path.components().skip(2).collect::<PathBuf>().to_string_lossy()));
					}
				}
				
			} else {
				println!("File {id} not found! ");
			}
		}

		// Add export
		if !file.exports.is_empty() {
    		file.code += &format!("\nmodule.exports = {{ {} }};\n", file.exports.iter().join(", "));
    	}

   		file.code.insert_str(0, &format!("// {}\n", file.module_id));
	});


	// Write files
	for file in files.values() {		
		let path = PathBuf::from_str("output").unwrap().join(&file.path);

		std::fs::create_dir_all(path.parent().unwrap()).unwrap();

		let mut output = std::fs::OpenOptions::new()
			.write(true)
			.truncate(true)
			.create(true)
			.open(path)
			.unwrap();

		output.write_all(file.code.trim().as_bytes()).unwrap();
	}
}


use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use uuid::Uuid;

fn unresolved_references(code: &str) -> HashSet<String> {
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

fn references_used(code: &str, refs: &HashSet<String>) -> HashSet<String> {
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

fn references_declared(code: &str, refs: &HashSet<String>) -> HashSet<String> {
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

fn top_level_variables(code: &str) -> HashSet<String> {
	let allocator = Allocator::default();

	let source_type = SourceType::mjs();

	let ret = Parser::new(&allocator, code, source_type).parse();

 	let semantic_ret = SemanticBuilder::new()
  		.with_check_syntax_error(true)
        .build(&ret.program);
    let semantic = semantic_ret.semantic;

    let root_scope_id = semantic.scoping().root_scope_id();
    
    let top_level_variables: HashSet<String> = semantic
        .scoping()
        .symbol_ids()
        .filter(|&symbol_id| {
            semantic.scoping().symbol_scope_id(symbol_id) == root_scope_id
        })
        .map(|symbol_id| {
            semantic.scoping().symbol_name(symbol_id).to_string()
        })
        .collect();


    top_level_variables
}