use std::{collections::{HashMap, HashSet, VecDeque}, io::Write, path::PathBuf, str::FromStr};

use itertools::Itertools;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use rayon::iter::{IntoParallelRefMutIterator, ParallelIterator};
use regex::{Captures, Regex};

mod oxc;

#[derive(Default, Debug, Clone)]
pub struct Export {
	pub obfuscated_name: Option<String>,
	pub definition: String
}

#[derive(Debug, Clone)]
pub enum Import {
	WebpackModule {
		id: u32,
		original_definition: String,
	},
	File {
		module_id: u32,
		file_id: u32,
		rename_from: String,
		definition: String,
	},
	SameModule {
		file_id: u32,
	}
}

#[derive(Default, Debug, Clone)]
pub struct File {
	/// File id
	pub id: u32,
	/// Module id
	pub module_id: u32,

	/// File name (with extension)
	pub name: String,
	/// Relative file path to root
	pub path: PathBuf,

	/// Source code of the file
	pub code: String,

	/// Explicit exports used in other modules
	pub exports: Vec<Export>,
	/// Implicit exports used in same module
	pub mod_exports: Vec<Export>,
	/// Explicit imports from other modules
	pub imports: Vec<Import>,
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
	pub exports: Vec<Export>,
	/// Explicit imports from other modules
	pub imports: Vec<Import>,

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
    let module_split_re = Regex::new(r"(?m)^// CONCATENATED MODULE: (.*)$").unwrap();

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
		let multifile = code.contains("CONCATENATED MODULE");

		let module = Module {
			id,
			multifile: multifile,
			code,
			..Default::default()
		};

		modules.insert(id, module);
	}

	// Handle exports
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		// Get cross-module export declarations and remove them from code
		module.code = export_block_re.replace_all(&module.code, |caps: &Captures| {
			for export in export_def_re.captures_iter(&caps[1]) {
				let export = Export {
					obfuscated_name: Some(export[1].to_string()),
					definition: export[2].to_string()
				};
				module.exports.push(export);
			}

			""
		}).to_string();

		// Store unused export declarations and remove them from code
		module.code = unused_export_re.replace_all(&module.code, |caps: &Captures| {
			let bindings = caps[1]
            	.split(',')
            	.map(|s| s.trim())
            	.filter(|s| !s.is_empty())
            	.map(|x| Export { definition: x.to_string(), ..Default::default() });

			module.exports.extend(bindings);

			""
		}).to_string();
	});

	// Split modules to files. Find name and path of files
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		if module.multifile && (module.id == 0 || module.id == 49688) {
			for (i, code) in split_module(&module.code).into_iter().enumerate() {
				let path = module_split_re
					.captures(&code)
					.map(|caps| PathBuf::from_str(caps[1].trim_start_matches("../")).unwrap())
					.unwrap(); // Should always exist

				let name = path.file_name().unwrap().to_string_lossy().to_string();

				let file = File {
					id: i as u32,
					module_id: module.id,
					code,
					path,
					name,
					..Default::default()
				};

				module.files.push(file);
			}
		} else {
			// Basically it's the same module file as is
			let (path, name) = if let Some(path) = id_to_path.get(&module.id).cloned() {
				let name = path.file_name().unwrap().to_string_lossy().to_string();

				(path, name)
			} else {
				// Try to get name of file from sourceMappingURL definition
				let name = if let Some(cap) = source_map_re.captures(&module.code) && let Some(name) = cap.get(1).map(|x| x.as_str().trim_end_matches(".map").to_string()) {
					name
				} else {
					format!("{}.js", module.id)
				};

				let path = if let Some(path) = name_to_path(&name) {
					path
				} else {
					println!("WARN: Did not found path for file {name} (Webpack ID: {})", module.id);
					"terra/js/unsorted"
				};

				let path = PathBuf::from_str(path).unwrap().join(&name);

				(path, name)
			};

			let file = File {
				id: 0,
				module_id: module.id,
				code: module.code.clone(),
				path,
				name,
				..Default::default()
			};

			module.files.push(file);
		}
	});

	// Check what file owns what export from the module export
	// Populates `file.exports`
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		let mut list_of_exports: HashSet<_> = module.exports.iter().map(|x| &x.definition).cloned().collect();

		for file in module.files.iter_mut() {
			let bindings = oxc::bindings(&file.code);

			for export in module.exports.iter().filter(|x| bindings.contains(&x.definition)).cloned() {
				if !list_of_exports.remove(&export.definition) {
					println!("ERROR: Export '{}' already exists for module {} (File: {})", export.definition, module.id, file.id + 1)
				}
				file.exports.push(export);
			}
		}

		for nf_export in list_of_exports {
			println!("ERROR: Export '{nf_export}' was not found in any files for module {}", module.id)
		}
	});

	// Populates `file.imports`
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		// Get all cross-module imports and remove them from the code
		for file in module.files.iter_mut() {
			file.code = import_def_re.replace_all(&file.code, |caps: &Captures| {
				let module_id = caps[2].parse().unwrap();
				let original_definition = caps[1].to_string();

				let import = Import::WebpackModule { 
					id: module_id, 
					original_definition 
				};

				file.imports.push(import);

				""
			}).to_string();
		}

		// Append imports of previous files to the start
		// This basically mimics webpack imports. Most of them are probably not needed, but oh well.
		// TODO: Prune unused parent imports
		for i in 0..module.files.len() - 1 {
			let (left, right) = module.files.split_at_mut(i + 1);

			let prev = &left[i];
			let current = &mut right[0];

			let prev_import = Import::SameModule {
				file_id: i as u32,
		 	};

			let mut new_imports = prev.imports.clone();
			new_imports.push(prev_import);
			new_imports.append(&mut current.imports);

			current.imports = new_imports;
		}
	});

	// Files in-between modules doesn't have export data, so we need to construct it manually
	modules.par_iter_mut().map(|x| x.1).for_each(|module| {
		let files_temp = module.files.clone();
		for (i, file) in module.files.iter_mut().enumerate() {
			let imports: HashSet<String> = file.imports.iter()
				.filter_map(|x| if let Import::WebpackModule { original_definition, .. } = x { Some(original_definition) } else { None })
				.cloned()
				.collect();
			
			let bindings: HashSet<String> = oxc::bindings(&file.code).difference(&imports).cloned().collect();
			
			let mut exports = HashSet::<String>::new();

			for other_file in files_temp.iter().skip(i + 1) {
				let unresolved = oxc::unresolved_references(&other_file.code);

				for reference in bindings.intersection(&unresolved) {
					exports.insert(reference.clone());
				}
			}

			for export in exports {
				if file.exports.iter().any(|x| x.definition == export) {
					continue;
				}

				file.exports.push(Export { obfuscated_name: None, definition: export });
			}
		}
	});

	#[derive(PartialEq, Eq, Hash, Clone, Copy)]
	pub struct FileRef {
		pub file_id: u32,
		pub module_id: u32,
	}

	// Replace all module imports to file imports
	// Replace all variables from old import names to new ones
	let temp_modules = modules.clone();
	modules.par_iter_mut().flat_map(|x| &mut x.1.files).for_each(|file| {
		let mut file_names = HashMap::new();
		let mut used_names = HashSet::new();
     	let mut import_string = String::new();

		let allocator = Allocator::default();
		let code_clone = file.code.clone();
		let ret = Parser::new(&allocator, &code_clone, SourceType::mjs()).parse();
   		let semantic = SemanticBuilder::new().build(&ret.program).semantic;


		for import in &file.imports {
			match import {
				Import::WebpackModule { id, original_definition } => {
					let imported_module = temp_modules.get(&id).unwrap();
					for imported_file in &imported_module.files {

						let mut name = imported_file.name.trim_end_matches(".js").replace('-', "_");

						// Prepend '_' if variable already used in file to remove conflicts
						loop {						
							if used_names.contains(&name) || oxc::is_global(&name) || semantic.scoping().symbol_names().any(|x| x == name)  {
								name.insert_str(0, "_");
							} else {
								break;
							}
						}

						used_names.insert(name.clone());
				
						file_names.entry(FileRef { file_id: imported_file.id, module_id: imported_file.module_id }).or_insert(name.clone());

						let component_count = file.path.components().count() - 3;
						import_string += &format!("import * as {} from './{}{}';\n", name, "../".repeat(component_count), imported_file.path.components().skip(2).collect::<PathBuf>().to_string_lossy());
					}

					let pattern = format!(r"\b{}\s*/\*\s*\.?(.*?)\s*\*/\s*.([a-zA-Z0-9_$]{{1,2}})", regex::escape(original_definition));
					let import_use_re = Regex::new(&pattern).unwrap();

					file.code = import_use_re.replace_all(&file.code, |caps: &regex::Captures| {
						let mut definition = caps[1].to_string();
						let obf_name = caps[2].to_string();
						if definition == "[\"default\"]" {
							definition = "default".to_string()
						}

						let imported_file = if definition == "default" {
							imported_module.files.iter().find(|x| default_export_re.is_match(&x.code)).unwrap()
						} else {
							imported_module.files.iter().find(|x| x.exports.iter().any(|x| x.obfuscated_name.as_ref() == Some(&obf_name))).unwrap()
						};
						
						let name = file_names.get(&FileRef { file_id: imported_file.id, module_id: imported_file.module_id }).unwrap();

						format!("{}.{}", name, definition)
					}).to_string();

					// Fix when "OS" reference is used with no comment. Very janky, but works at least.
					let pattern = format!(r"\b{}.(OS)", regex::escape(&original_definition));
					let re = Regex::new(&pattern).unwrap();

					file.code = re.replace_all(&file.code, |caps: &regex::Captures| {
						let obf_name = caps[1].to_string();

						let imported_file = imported_module.files.iter().find(|x| x.exports.iter().any(|x| x.obfuscated_name.as_ref() == Some(&obf_name))).unwrap();
						let name = file_names.get(&FileRef { file_id: imported_file.id, module_id: imported_file.module_id }).unwrap();

						format!("{}.{}", name, caps[1].to_string())
					}).to_string();
				},
				Import::SameModule { file_id } => {
					let imported_file = &temp_modules.get(&file.module_id).unwrap().files[*file_id as usize];
					
					let mut name = imported_file.name.trim_end_matches(".js").replace('-', "_");

					// Prepend '_' if variable already used in file to remove conflicts
					loop {						
						if used_names.contains(&name) || oxc::is_global(&name) || semantic.scoping().symbol_names().any(|x| x == name)  {
							name.insert_str(0, "_");
						} else {
							break;
						}
					}

					used_names.insert(name.clone());

					
					for unresolved in oxc::unresolved_references(&file.code).iter().filter(|x| imported_file.exports.iter().any(|y| y.definition == **x)) {
						let re = fancy_regex::Regex::new(&format!(r#"(?<= |\()\b{}\b(?!:)"#, regex::escape(unresolved))).unwrap();

						file.code = re.replace_all(&file.code, |cap: &fancy_regex::Captures| {
							let arg = cap[0].to_string();
							format!("{}.{}", name, arg)
						}).to_string();
					}

					let component_count = file.path.components().count() - 3;
					import_string += &format!("import * as {} from './{}{}';\n", name, "../".repeat(component_count), imported_file.path.components().skip(2).collect::<PathBuf>().to_string_lossy());
				},
				_ => continue
			}
		}

		file.code.insert_str(0, &import_string);
	});

		// 	// Rename references in-code, store them to use in new import definitions
		// 	for import in file.imports.iter_mut() {
		// 		let pattern = format!(r"\b{}\s*/\*\s*\.?(.*?)\s*\*/\s*.([a-zA-Z0-9_$]{{1,2}})", regex::escape(&import.original_definition));
		// 		let import_use_re = Regex::new(&pattern).unwrap();

		// 		module.code = import_use_re.replace_all(&module.code, |caps: &regex::Captures| {
		// 			let mut definition = caps[1].to_string();
		// 			if definition == "[\"default\"]" {
		// 				definition = "default".to_string()
		// 			}
		// 			import.imported_definitions.insert(definition.clone());

		// 			format!("{}.{}", import.new_definition, definition)
		// 		}).to_string();

		// 		// Fix when "OS" reference is used with no comment. Very janky, but works at least.
		// 		let pattern = format!(r"\b{}.(OS)", regex::escape(&import.original_definition));
		// 		let re = Regex::new(&pattern).unwrap();

		// 		module.code = re.replace_all(&module.code, |caps: &regex::Captures| {
		// 			import.imported_definitions.insert(caps[1].to_string());
		// 			format!("{}.{}", import.new_definition, caps[1].to_string())
		// 		}).to_string();
		// 	}
		// }



		// // Replace import block with ESM import block
		// module.code = import_def_re.replace_all(&module.code, |cap: &Captures| {
		// 	let module_id = cap[2].parse().unwrap();

		// 	let other_module = temp_modules.get(&module_id).unwrap();
		// 	let import = &module.imports.iter().find(|x| x.module_id == module_id).unwrap();

		// 	let component_count = module.path.components().count() - 3;
		// 	format!("import * as {} from './{}{}';", import.new_definition, "../".repeat(component_count), other_module.path.components().skip(2).collect::<PathBuf>().to_string_lossy())
		// }).to_string();

	

	// Write exports
	modules.par_iter_mut().flat_map(|x| &mut x.1.files).for_each(|file| {
		if file.exports.is_empty() {
			return;
		}
		
		let export_str = format!("export {{ {} }};\n", file.exports.iter().map(|x| &x.definition).join(", ")).to_string();
		file.code.insert_str(0, &export_str);
	});

	// Cleanup
	modules.par_iter_mut().flat_map(|x| &mut x.1.files).for_each(|file| {
		file.code = file.code.replace("window.require && __webpack_require__(79896)", "require(\"fs\")");
		file.code = file.code.lines()
			.filter(|x| !x.contains("unused harmony export"))
			.filter(|x| !x.contains("sourceMappingURL"))
			.filter(|x| !x.starts_with("// EXPORTS"))
			.filter(|x| !x.starts_with("// EXTERNAL MODULE"))
			.filter(|x| !x.starts_with("// CONCATENATED MODULE"))
			.join("\n");

		 file.code = default_export_re.replace_all(&file.code, "export default ${name};").to_string();
	});

	// Write files
	for module in modules.values() {
		for file in &module.files {
			let path = PathBuf::from_str("output").unwrap().join(&file.path);

			std::fs::create_dir_all(path.parent().unwrap()).unwrap();

			let mut output = std::fs::OpenOptions::new()
				.write(true)
				.truncate(true)
				.create(true)
				.open(path)
				.unwrap();

			let mut code = file.code.clone();

			code.insert_str(0, &format!("// Webpack ID: {} ({}/{})\n\n", module.id, file.id + 1, module.files.iter().count()));

			output.write_all(code.as_bytes()).unwrap();
		}
	}
}

/// Map some files without debug info to correct directories
fn name_to_path(name: &str) -> Option<&str> {
	match name {
		"mat3" => Some("terra/js/engine/utils"),
		name if name.starts_with("figure-") => Some("terra/js/engine/figure"),
		name if name.starts_with("wype-") => Some("terra/js/wype"),
		name if name.starts_with("enemy-") => Some("terra/js/features/enemies"),
		name if name.starts_with("wm-") => Some("terra/js/weltmeister/base"),
		_ => None
	}
}

/// Split module code into separate parts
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
