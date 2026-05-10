use std::{collections::{HashMap, HashSet}, io::Write, path::{PathBuf}, str::FromStr};

use itertools::Itertools;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use rayon::iter::{IntoParallelRefMutIterator, ParallelIterator};
use regex::{Captures, Regex};

mod oxc;

#[derive(Default, Debug, Clone)]
pub struct ModuleExport {
	pub obfuscated_name: Option<String>,
	pub definition: String
}

#[derive(Default, Debug, Clone)]
pub struct ModuleImport {
	pub module_id: u32,
	pub original_definition: String,
	pub new_definition: String,
	pub definitions: HashSet<String>
}

#[derive(Default, Debug, Clone)]
pub struct File {
	/// Module id
	pub module_id: u32,
	///  Source code of the file
	pub code: String,
	/// Relative file path to root
	pub path: PathBuf,
	/// File name (with extension)
	pub file_name: String,
	/// Explicit exports used in other modules
	pub exports: Vec<ModuleExport>,
	/// Explicit imports from other modules
	pub imports: Vec<ModuleImport>,
}

#[derive(Default, Debug, Clone)]
pub struct Module {
	/// Module id
	pub id: u32,
	/// Does this module have multiple files
	pub multifile: bool,
	///  Source code of the module
	pub code: String,
	/// Relative file path to root
	pub path: PathBuf,
	/// File name (with extension)
	pub file_name: String,
	/// Explicit exports used in other modules
	pub exports: Vec<ModuleExport>,
	/// Explicit imports from other modules
	pub imports: Vec<ModuleImport>,

	/// Files
	pub files: Vec<File>,
}

fn main() {

	// Regexes
	let external_module_re = Regex::new(r"// EXTERNAL MODULE: (.*?)(?: \+ (\d+) modules)?\s+.*?__webpack_require__\((\d+)\);").unwrap();
	let export_block_re = Regex::new(r"(?s)__webpack_require__\.d\(__webpack_exports__,\s*\{(.*?)\}\);").unwrap();
    let export_def_re = Regex::new(r#"(?m)^\s*([a-zA-Z0-9_$]+):\s*\(\)\s*=>\s*\(\/\*\s*binding\s*\*\/\s*([a-zA-Z0-9_$]+)\)"#).unwrap();
    let unused_export_re = Regex::new(r"(?m)^(?:// UNUSED EXPORTS:|/\* unused harmony exports)\s*(.*?)(?:\s*\*/|$)").unwrap();
    let import_def_re = Regex::new(r"var\s+([a-zA-Z0-9_$]+)\s*=\s*__webpack_require__\((\d+)\);").unwrap();
    let source_map_re = Regex::new(r"//# sourceMappingURL=(.*)$").unwrap();
    let default_export_re = Regex::new(r#"/\* harmony default export \*/ const __WEBPACK_DEFAULT_EXPORT__ = \((?P<name>\w+)\);"#).unwrap();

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
		.map(|x| if x.starts_with(";// CONCATENATED MODULE") { x.trim_start_matches(';') } else { x })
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
		let mut code = i.lines().filter(|x| !x.starts_with("/***/")).join("\n");

		code.insert_str(0, &format!("// Module {}\n", id));

		let mut path = id_to_path.get(&id).cloned();
		let mut name = path.as_ref().map(|x| x.file_name().unwrap().to_string_lossy().to_string());

		if id == 0 {
			name = Some("main.js".to_string());
			path = Some(PathBuf::from_str("terra/js/main.js").unwrap())
		}

		if name.is_none() && let Some(cap) = source_map_re.captures(&code) {
			name = cap.get(1).map(|x| x.as_str().trim_end_matches(".map").to_string())
		}

		if name.is_none() {
			name = Some(id.to_string() + ".js");
		}

		let name = name.unwrap();

		if path.is_none() {
			path = Some(PathBuf::from_str("terra/js/unknown").unwrap().join(&name))
		}

		let path = path.unwrap();

		let module = Module {
			id,
			multifile: code.contains("CONCATENATED MODULE") && name == "map-interact.js",
			code,
			path,
			file_name: name,
			..Default::default()
		};

		modules.insert(id, module);
	}

	// Handle Exports
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		// Get cross-module export declarations
		for block in export_block_re.captures_iter(&module.code) {
			for export in export_def_re.captures_iter(&block[1]) {
				let export = ModuleExport {
					obfuscated_name: Some(export[1].to_string()),
					definition: export[2].to_string()
				};
				module.exports.push(export);
			}
		}

		// Store unused export declarations and clean up
		unused_export_re.replace_all(&module.code, |caps: &Captures| {
			let bindings = caps[1]
            	.split(',')
            	.map(|s| s.trim())
            	.filter(|s| !s.is_empty())
            	.map(|x| ModuleExport { definition: x.to_string(), ..Default::default() });

			module.exports.extend(bindings);

			""
		});

		// Replace export block with ESM export block
		module.code = export_block_re.replace_all(&module.code, &format!("export {{ {} }};", module.exports.iter().map(|x| &x.definition).join(", "))).to_string();
	});

	// Handle Imports
	let temp_modules = modules.clone();
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		let allocator = Allocator::default();
		let ret = Parser::new(&allocator, &module.code, SourceType::mjs()).parse();
   		let semantic = SemanticBuilder::new().build(&ret.program).semantic;

		// Get all croll-module imports
		for import in import_def_re.captures_iter(&module.code) {
			let module_id = import[2].parse().unwrap();
			let original_definition = import[1].to_string();

			// Rename webpack autogenerated import names with our generated variants
			let new_definition = if !original_definition.contains("WEBPACK_IMPORTED_MODULE") {
				original_definition.clone()
			} else {
				let other_module = temp_modules.get(&module_id).unwrap();
				// Use name of the module
				let mut name = other_module.file_name.trim_end_matches(".js").replace('-', "_");

				// Prepend '_' if variable already used in file to remove conflicts
				if oxc::is_global(&name) || semantic.scoping().symbol_names().any(|x| x == name)  {
					name.insert_str(0, "_");
				}
				
				name
			};
			
			let import = ModuleImport {
				module_id: import[2].parse().unwrap(),
				original_definition: import[1].to_string(),
				new_definition: new_definition,
				definitions: HashSet::new()
			};

			module.imports.push(import);
		}

		// Rename references in-code, store them to use in new import definitions
		for import in module.imports.iter_mut() {
			let pattern = format!(r"\b{}\s*/\*\s*\.?(.*?)\s*\*/\s*.([a-zA-Z0-9_$]{{1,2}})", regex::escape(&import.original_definition));
			let import_use_re = Regex::new(&pattern).unwrap();

			module.code = import_use_re.replace_all(&module.code, |caps: &regex::Captures| {
				let mut definition = caps[1].to_string();
				if definition == "[\"default\"]" {
					definition = "default".to_string()
				}
				import.definitions.insert(definition.clone());
				
				format!("{}.{}", import.new_definition, definition)
			}).to_string();

			// Fix when "OS" reference is used with no comment. Very janky, but works at least.
			let pattern = format!(r"\b{}.(OS)", regex::escape(&import.original_definition));
			let re = Regex::new(&pattern).unwrap();

			module.code = re.replace_all(&module.code, |caps: &regex::Captures| {
				import.definitions.insert(caps[1].to_string());
				format!("{}.{}", import.new_definition, caps[1].to_string())
			}).to_string();
		}

		// Replace import block with ESM import block
		module.code = import_def_re.replace_all(&module.code, |cap: &Captures| {
			let module_id = cap[2].parse().unwrap();

			let other_module = temp_modules.get(&module_id).unwrap();
			let import = &module.imports.iter().find(|x| x.module_id == module_id).unwrap();

			let component_count = module.path.components().count() - 3;
			format!("import * as {} from './{}{}';", import.new_definition, "../".repeat(component_count), other_module.path.components().skip(2).collect::<PathBuf>().to_string_lossy())
		}).to_string();

	});

	// Cleanup
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		module.code = module.code.replace("window.require && __webpack_require__(79896)", "require(\"fs\")");
		module.code = module.code.lines()
			.filter(|x| !x.contains("unused harmony export"))
			.filter(|x| !x.contains("sourceMappingURL"))
			.join("\n");

		 module.code = default_export_re.replace_all(&module.code, "export default ${name};").to_string();	
	});

	// Write files
	for module in modules.values() {
		let path = PathBuf::from_str("output").unwrap().join(&module.path);

		std::fs::create_dir_all(path.parent().unwrap()).unwrap();

		let mut output = std::fs::OpenOptions::new()
			.write(true)
			.truncate(true)
			.create(true)
			.open(path)
			.unwrap();

		let code = oxc::prettify(&module.code);

		output.write_all(code.as_bytes()).unwrap();
	}
}

fn split_module(code: &str) -> Vec<String> {
	let mut parts = Vec::new();
    let mut current = String::new();

    let mut seen_concat = false;
    
    for line in code.lines() {
            let is_external = line.starts_with("// EXTERNAL MODULE");
            let is_concat = line.starts_with("// CONCATENATED MODULE");
    
            if seen_concat && (is_external || is_concat) {
                parts.push(std::mem::take(&mut current));

               	current.push_str(line);
               	current.push('\n');
                
                seen_concat = false;
                continue;
            }
    
            if is_concat {
                seen_concat = true;
            }
    
            current.push_str(line);
            current.push('\n');
        }
    
        if !current.trim().is_empty() {
            parts.push(current.trim().to_string());
        }
    
        parts
    }
