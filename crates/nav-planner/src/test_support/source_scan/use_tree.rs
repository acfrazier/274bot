use syn::UseTree;

/// One leaf of a flattened `use` tree: the target path, the name it binds
/// locally, and whether it is a glob.
#[derive(Clone)]
pub(super) struct UseLeaf {
    pub path: Vec<String>,
    pub local_name: Option<String>,
    pub glob: bool,
}

/// Flattens a `use` tree into its leaves, tracking the path prefix.
pub(super) fn flatten_use_tree(
    tree: &UseTree,
    prefix: &mut Vec<String>,
    output: &mut Vec<UseLeaf>,
) {
    match tree {
        UseTree::Path(node) => {
            prefix.push(node.ident.to_string());
            flatten_use_tree(&node.tree, prefix, output);
            prefix.pop();
        }
        UseTree::Name(node) => {
            let name = node.ident.to_string();
            if name == "self" {
                output.push(UseLeaf {
                    path: prefix.clone(),
                    local_name: prefix.last().cloned(),
                    glob: false,
                });
            } else {
                prefix.push(name.clone());
                output.push(UseLeaf {
                    path: prefix.clone(),
                    local_name: Some(name),
                    glob: false,
                });
                prefix.pop();
            }
        }
        UseTree::Rename(node) => {
            let name = node.ident.to_string();
            let path = if name == "self" {
                prefix.clone()
            } else {
                let mut path = prefix.clone();
                path.push(name);
                path
            };
            output.push(UseLeaf {
                path,
                local_name: Some(node.rename.to_string()),
                glob: false,
            });
        }
        UseTree::Glob(_) => output.push(UseLeaf {
            path: prefix.clone(),
            local_name: None,
            glob: true,
        }),
        UseTree::Group(node) => {
            for item in &node.items {
                flatten_use_tree(item, prefix, output);
            }
        }
    }
}
