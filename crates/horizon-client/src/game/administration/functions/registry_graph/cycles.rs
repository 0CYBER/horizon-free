//! Recursive references are validation problems, reported together by
//! `VanillaRegistries.validateLootData` after the registry holders bind.
use super::{Edge, Key, Registry};
use std::collections::BTreeMap;

/// Borrow the active path. Only a cycle needs a rendered diagnostic.
pub(super) struct Step<'a> {
    pub(super) parent: Option<&'a Step<'a>>,
    pub(super) key: &'a Key,
    pub(super) edge: &'a Edge,
}

impl Step<'_> {
    fn node<'a>(&self, report: &'a mut Report) -> &'a mut Node {
        let node = if let Some(parent) = self.parent {
            let at = parent.node(report);
            if self.key.tag {
                at.child(&format!(
                    "->{{#{}@ResourceKey[minecraft:root / minecraft:{}]}}",
                    self.key.id,
                    self.key.registry.directory()
                ))
            } else {
                at.child(&format!("->{}", self.key.path()))
            }
        } else {
            report
                .groups
                .entry(self.key.registry)
                .or_default()
                .child(&self.key.path())
        };
        node.fields(&self.edge.path)
    }
}

#[derive(Default)]
pub(super) struct Report {
    pub(super) count: usize,
    groups: BTreeMap<Registry, Node>,
}

impl Report {
    pub(super) fn record(&mut self, step: &Step<'_>) {
        let target = &step.edge.target;
        let mut registry = format!("minecraft:{}", target.registry.directory());
        if target.tag {
            registry = format!("ResourceKey[minecraft:root / {registry}]");
        }
        let message = format!(
            "{} of type {registry} is recursively called",
            target.display_id()
        );
        step.node(self).problems.push(message);
        self.count += 1;
    }

    pub(super) fn message(mut self) -> Option<String> {
        if self.count == 0 {
            return None;
        }
        let mut text = String::from("Found validation problems in loot data: ");
        // LootDataType.values() defines the order of validation, independent
        // of the order in which the registry loader bound these holders.
        let mut root = Node::default();
        for registry in [
            Registry::Predicate,
            Registry::Modifier,
            Registry::Slots,
            Registry::Table,
            Registry::Float,
            Registry::Int,
        ] {
            if let Some(group) = self.groups.remove(&registry) {
                root.children.extend(group.children);
            }
        }
        root.render(&mut text, 0);
        Some(text)
    }
}

#[derive(Default)]
struct Node {
    element: String,
    children: Vec<Self>,
    problems: Vec<String>,
}

impl Node {
    fn child(&mut self, element: &str) -> &mut Self {
        // The field visitor and graph walk both visit siblings in depth-first
        // order, so every occurrence of a shared prefix is consecutive.
        if self
            .children
            .last()
            .is_none_or(|last| last.element != element)
        {
            self.children.push(Self {
                element: element.to_owned(),
                ..Self::default()
            });
        }
        self.children.last_mut().unwrap()
    }

    /// `Validatable.validateHolderSet` visits a field and then each index.
    /// Plain lists use a single indexed field, e.g. `.pools[0]`. Keep map
    /// keys intact even when a score name contains a dot.
    fn fields(&mut self, path: &str) -> &mut Self {
        let mut node = self;
        let mut start = 0;
        let mut in_index = false;
        for (i, c) in path.char_indices() {
            if !in_index
                && i > start
                && (c == '.'
                    || (c == '['
                        && matches!(
                            &path[start..i],
                            ".terms" | ".functions" | ".value" | ".inputs"
                        )))
            {
                node = node.child(&path[start..i]);
                start = i;
            }
            match c {
                '[' => in_index = true,
                ']' => in_index = false,
                _ => {}
            }
        }
        if path.is_empty() {
            node
        } else {
            node.child(&path[start..])
        }
    }

    /// `ProblemReporter.Collector.getTreeReport`: collapse single paths,
    /// indent siblings and include the severity of every problem.
    fn render(&self, text: &mut String, depth: usize) {
        text.push_str(&self.element);
        match (&self.children[..], &self.problems[..]) {
            ([child], []) => child.render(text, depth),
            ([], [problem]) => {
                text.push_str(": [Error] ");
                text.push_str(problem);
            }
            _ => {
                text.push(':');
                let indent = format!("\n{}", "  ".repeat(depth + 1));
                for child in &self.children {
                    text.push_str(&indent);
                    child.render(text, depth + 1);
                }
                for problem in &self.problems {
                    text.push_str(&indent);
                    text.push_str("[Error] ");
                    text.push_str(problem);
                }
            }
        }
    }
}
