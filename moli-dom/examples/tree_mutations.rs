//! Run with `cargo run --release -p moli-dom --example tree_mutations`.
//! Each phase mutates the same rows. Node creation and tree-order checks are
//! outside the timed intervals. Neither path requires a JS engine.

use std::time::Instant;

use moli_dom::native::{DomHost, NativeDom};

fn time(operation: impl FnOnce()) -> u128 {
    let start = Instant::now();
    operation();
    start.elapsed().as_nanos()
}

// Call the two public APIs directly, including host bookkeeping only for DomHost.
macro_rules! measure_tree {
    ($tree:expr, $depth:expr, $template:expr, $count:expr) => {{
        let mut tree = $tree;
        // An unrelated template forces host-including cycle checks.
        if $template {
            tree.create_element("template");
        }
        let mut parent = tree.document_node_id();
        for _ in 0..=$depth {
            let level = tree.create_element("div");
            assert!(tree.append_child(parent, level));
            parent = level;
        }
        let left = tree.create_element("section");
        let right = tree.create_element("section");
        let anchor = tree.create_element("span");
        assert!(tree.append_child(parent, left));
        assert!(tree.append_child(parent, right));
        assert!(tree.append_child(right, anchor));
        let rows: Vec<_> = (0..$count).map(|_| tree.create_element("div")).collect();
        let labels: Vec<_> = (0..$count)
            .map(|_| tree.create_text_node("label"))
            .collect();

        let append = time(|| {
            for &row in &rows {
                assert!(tree.append_child(left, row));
            }
        });
        assert!(tree.child_ids(left).eq(rows.iter().copied()));
        let text = time(|| {
            for (&row, &label) in rows.iter().zip(&labels) {
                assert!(tree.append_child(row, label));
            }
        });
        let reparent = time(|| {
            for &row in &rows {
                assert!(tree.append_child(right, row));
            }
        });
        assert_eq!(tree.first_child(left), None);
        assert!(
            tree.child_ids(right)
                .eq(std::iter::once(anchor).chain(rows.iter().copied()))
        );
        let reorder = time(|| {
            for &row in &rows {
                assert!(tree.insert_before(right, row, Some(anchor)));
            }
        });
        assert!(
            tree.child_ids(right)
                .eq(rows.iter().copied().chain([anchor]))
        );
        let remove = time(|| {
            for &row in &rows {
                assert!(tree.remove_child(right, row));
            }
        });
        assert!(tree.child_ids(right).eq([anchor]));
        for (&row, &label) in rows.iter().zip(&labels) {
            assert_eq!(tree.parent_node(row), None);
            assert_eq!(tree.parent_node(label), Some(row));
        }
        [append, text, reparent, reorder, remove]
    }};
}

fn main() {
    let new_dom = || NativeDom::new_html("https://mutation.test/".parse().unwrap());
    println!("api,depth,template,rows,append_ns,text_ns,reparent_ns,reorder_ns,remove_ns");
    for (depth, template, count) in [
        (0, false, 256),
        (0, false, 16_000),
        (64, false, 16_000),
        (64, true, 16_000),
    ] {
        let native = measure_tree!(new_dom(), depth, template, count);
        let host = measure_tree!(DomHost::from_dom(new_dom()), depth, template, count);
        if count == 256 {
            continue;
        }
        for (api, [append, text, reparent, reorder, remove]) in
            [("NativeDom", native), ("DomHost", host)]
        {
            println!(
                "{api},{depth},{template},{count},{append},{text},{reparent},{reorder},{remove}"
            );
        }
    }
}
