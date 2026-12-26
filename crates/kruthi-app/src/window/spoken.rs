//! Tells screen readers what is in the window, in the words of AccessKit.

use accesskit::{Action, Live, Node, NodeId, Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate};

use crate::app::described::{Description, Kind};

const WINDOW: NodeId = NodeId(0);

/// All of it, as what stayed the same is not told again by AccessKit.
pub fn tree(description: Description, scale: f64) -> TreeUpdate {
    let Description { title, nodes, focus } = description;
    let mut window = Node::new(Role::Window);
    window.set_label(title);
    window.set_children(nodes.iter().map(|n| NodeId(n.id)).collect::<Vec<_>>());
    let mut all = vec![(WINDOW, window)];
    for node in nodes {
        let mut told = Node::new(match node.kind {
            Kind::Text => Role::Label,
            Kind::Heading => Role::Heading,
            Kind::Button => Role::Button,
            Kind::Field => Role::TextInput,
            Kind::Page => Role::Document,
        });
        // What is only text has it as its value.
        if node.kind == Kind::Text {
            told.set_value(node.name);
        } else {
            told.set_label(node.name);
        }
        if node.kind == Kind::Field {
            told.set_value(node.value);
        }
        if matches!(node.kind, Kind::Button | Kind::Field) {
            told.add_action(Action::Click);
        }
        if !matches!(node.kind, Kind::Text | Kind::Heading) {
            told.add_action(Action::Focus);
        }
        if let Some(is_on) = node.is_on {
            told.set_toggled(if is_on { Toggled::True } else { Toggled::False });
        }
        if node.is_news {
            told.set_live(Live::Polite);
        }
        let area = node.area;
        let edge = |v: f32| f64::from(v) * scale;
        told.set_bounds(Rect {
            x0: edge(area.x),
            y0: edge(area.y),
            x1: edge(area.x + area.w),
            y1: edge(area.y + area.h),
        });
        all.push((NodeId(node.id), told));
    }
    TreeUpdate {
        nodes: all,
        tree: Some(TreeInfo::new(WINDOW)),
        tree_id: TreeId::ROOT,
        focus: focus.map_or(WINDOW, NodeId),
    }
}
