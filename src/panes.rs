//! The tiled layout's panes: Patina's pane area (`patina::panes`), as in
//! Programmer. Each part of UnAmp is a tab that can be dragged into any
//! pane, or to a pane's edge to split it. Which parts are open is still the
//! config's `show_*`, shared with the floating windows and classic skins.
//!
//! The parts are ranked by importance. In a window too small for all of them
//! the least important are hidden (not closed), and the rest rearranged if
//! that keeps more of them, down to the player alone ([`arrange`]).

use egui::{Vec2, vec2};
use patina::panes::{Dir, LayoutEntry, Node, NodeEntry, PaneEntry, PaneId, Side};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Item {
    Player,
    Equalizer,
    Queue,
    Playlist,
    Library,
    Waveform,
}

impl Item {
    /// Its place in the order of importance, 0 the most: the last to go as
    /// the window shrinks.
    fn rank(self) -> u8 {
        match self {
            Item::Player => 0,
            Item::Queue | Item::Playlist => 1,
            Item::Library => 2,
            Item::Waveform => 3,
            Item::Equalizer => 4,
        }
    }

    /// The least size of its pane, tabs included, that it's usable in.
    fn min_size(self) -> Vec2 {
        match self {
            Item::Player => vec2(582.0, 216.0),
            Item::Queue | Item::Playlist => vec2(470.0, 150.0),
            Item::Library => vec2(500.0, 240.0),
            Item::Waveform => vec2(300.0, 130.0),
            Item::Equalizer => vec2(550.0, 292.0),
        }
    }

    /// How readily it takes the room a bigger window gives: the lists before
    /// anything else, and the controls last.
    fn growth(self) -> u8 {
        match self {
            Item::Library => 4,
            Item::Queue | Item::Playlist => LIST,
            Item::Waveform => 2,
            Item::Equalizer => CONTROLS,
            Item::Player => 0,
        }
    }

    /// Its share of the spare room when the panes are rearranged. The player
    /// has no use for more than its least.
    fn share(self) -> f32 {
        match self {
            Item::Player => 0.01,
            Item::Queue | Item::Playlist => 1.0,
            Item::Library => 1.5,
            Item::Waveform => 0.5,
            Item::Equalizer => 0.5,
        }
    }
}

/// The least height of the lists' pane under the player alone: its tabs,
/// buttons and a track.
const SHORT_LIST: f32 = 115.0;
/// The least [`Item::growth`] of a list. In a column every list grows; in a
/// row only the readiest part does.
const LIST: u8 = 3;
/// The most [`Item::growth`] of a part that's as low as it goes in a column
/// where something else can grow.
const CONTROLS: u8 = 1;
/// The width the player's column starts at.
const COLUMN_WIDTH: f32 = 582.0;
/// The width the library's side starts at, in the default window.
const SIDE_WIDTH: f32 = 702.0;
/// The weights in the user's layout are lengths in points. When they add up to
/// less than this they're shares instead, as Patina gives a new split.
const SHARES: f32 = 50.0;

pub type Panes = patina::panes::Panes<Item>;
/// The panes as kept in the config.
pub type Layout = LayoutEntry<Item>;

/// Player over equalizer over the lists, and the library over the waveform on
/// the right.
pub fn default_panes() -> Panes {
    let pane = |items: &[Item]| PaneEntry { items: items.to_vec(), shown: 0, state: () };
    let column = NodeEntry::Column(vec![
        (NodeEntry::Pane(0), 216.0),
        (NodeEntry::Pane(1), 292.0),
        (NodeEntry::Pane(2), 283.0),
    ]);
    let side = NodeEntry::Column(vec![(NodeEntry::Pane(3), 592.0), (NodeEntry::Pane(4), 200.0)]);
    let layout = Layout {
        tree: NodeEntry::Row(vec![(column, COLUMN_WIDTH), (side, SIDE_WIDTH)]),
        panes: vec![
            pane(&[Item::Player]),
            pane(&[Item::Equalizer]),
            pane(&[Item::Queue, Item::Playlist]),
            pane(&[Item::Library]),
            pane(&[Item::Waveform]),
        ],
        active: 3,
    };
    restore(&layout)
}

pub fn restore(layout: &Layout) -> Panes {
    Panes::restore(layout, Some)
}

/// Puts `item`, which is in no pane, near the parts it goes with.
pub fn open(panes: &mut Panes, item: Item) {
    use Item::*;
    if panes.pane(panes.active).is_some_and(|p| p.items.is_empty()) {
        panes.show(item);
        return;
    }
    // Beside which part, on which side of it (`None`: as a tab with it), and
    // the share of the two panes' space the new one takes.
    let places: &[(Item, Option<Side>, f32)] = match item {
        Player => &[
            (Equalizer, Some(Side::Top), 0.4),
            (Queue, Some(Side::Top), 0.4),
            (Playlist, Some(Side::Top), 0.4),
            (Library, Some(Side::Left), 0.44),
        ],
        Equalizer => &[
            (Player, Some(Side::Bottom), 0.58),
            (Queue, Some(Side::Top), 0.5),
            (Playlist, Some(Side::Top), 0.5),
            (Library, Some(Side::Left), 0.44),
        ],
        Queue | Playlist => &[
            (Queue, None, 0.0),
            (Playlist, None, 0.0),
            (Equalizer, Some(Side::Bottom), 0.48),
            (Player, Some(Side::Bottom), 0.6),
            (Library, Some(Side::Left), 0.44),
        ],
        Library => &[(Waveform, Some(Side::Top), 0.75)],
        Waveform => &[(Library, Some(Side::Bottom), 0.25)],
    };
    let place = places.iter().find_map(|&(by, side, share)| Some((panes.find(by)?, side, share)));
    match place {
        Some((by, None, _)) => {
            panes.activate(by);
            panes.show(item);
        }
        Some((by, Some(side), share)) => {
            panes.activate(by);
            panes.open_beside(item, side);
            set_share(&mut panes.tree, panes.active, by, share);
        }
        // Down the whole right side, past the player's column.
        None => {
            let first = panes.ids()[0];
            panes.activate(first);
            panes.open_beside(item, Side::Right);
            let id = panes.active;
            panes.tree.remove(id);
            let rest = std::mem::replace(&mut panes.tree, Node::Leaf(id));
            panes.tree = Node::Split { dir: Dir::Right, children: vec![(rest, COLUMN_WIDTH), (Node::Leaf(id), SIDE_WIDTH)] };
        }
    }
}

/// Gives pane `new` this share of the space it and its neighbour `by` have.
fn set_share(node: &mut Node, new: PaneId, by: PaneId, share: f32) {
    let Node::Split { children, .. } = node else {
        return;
    };
    let at = |id| children.iter().position(|(c, _)| *c == Node::Leaf(id));
    if let (Some(new), Some(by)) = (at(new), at(by)) {
        let total = children[new].1 + children[by].1;
        children[new].1 = total * share;
        children[by].1 = total * (1.0 - share);
        return;
    }
    children.iter_mut().for_each(|(c, _)| set_share(c, new, by, share));
}

/// The panes as they fit in the window.
pub struct Arrangement {
    pub tree: Node,
    /// Not the user's own layout, but one that fits more of the parts.
    pub rearranged: bool,
    pub hidden: Vec<PaneId>,
}

impl Arrangement {
    /// Whether this isn't the whole layout as the user made it.
    pub fn is_compact(&self) -> bool {
        self.rearranged || !self.hidden.is_empty()
    }
}

/// What to show of `panes` in `size`: as many as fit, the most important
/// first, in the user's layout or else rearranged. `resized` is the last
/// rearranged tree whose dividers were dragged, to keep those sizes.
pub fn arrange(panes: &Panes, size: Vec2, gap: f32, resized: Option<&Node>) -> Arrangement {
    let ranked = ranked(panes);
    let leaf = |id: &PaneId| (Node::Leaf(*id), main_item(panes, *id).map_or(1.0, Item::share));
    for count in (1..=ranked.len()).rev() {
        let (kept, hidden) = ranked.split_at(count);
        let room = Room { panes, gap, tight: count == 2 };
        let mut own = panes.tree.clone();
        hidden.iter().for_each(|id| {
            own.remove(*id);
        });
        let mut trees = vec![(own, false)];
        if let [first, second, third, rest @ ..] = kept {
            let pair = Node::Split { dir: Dir::Right, children: vec![leaf(second), leaf(third)] };
            let children = [leaf(first), (pair, 1.5)].into_iter().chain(rest.iter().map(leaf)).collect();
            trees.push((Node::Split { dir: Dir::Down, children }, true));
        }
        if count > 1 {
            for dir in [Dir::Down, Dir::Right] {
                trees.push((Node::Split { dir, children: kept.iter().map(leaf).collect() }, true));
            }
        }
        for (mut tree, rearranged) in trees {
            let min = min_size(&tree, &room);
            if count > 1 && (min.x > size.x + 0.5 || min.y > size.y + 0.5) {
                continue;
            }
            if let Some(resized) = resized.filter(|r| rearranged && same_shape(r, &tree)) {
                tree = resized.clone();
            }
            fit(&mut tree, &room, size, !rearranged);
            return Arrangement { tree, rearranged, hidden: hidden.to_vec() };
        }
    }
    Arrangement { tree: panes.tree.clone(), rearranged: false, hidden: Vec::new() }
}

/// The least size of the pane area: its most important pane's.
pub fn least_size(panes: &Panes) -> Vec2 {
    Room { panes, gap: 0.0, tight: false }.pane_min(ranked(panes)[0])
}

/// Takes the sizes of `shown`, some of `tree`'s panes after a divider was
/// dragged, into `tree`, the user's whole layout. `before` is `shown` before
/// the drag.
pub fn keep_sizes(tree: &mut Node, before: &Node, shown: &Node) {
    let (Node::Split { children: old, .. }, Node::Split { children: new, .. }) = (before, shown) else {
        return;
    };
    if old.iter().zip(new).any(|(a, b)| a.1 != b.1) {
        set_weights(tree, new);
    }
    for (old, new) in old.iter().zip(new) {
        keep_sizes(tree, &old.0, &new.0);
    }
}

/// Finds the split of `node` that `shown`'s children come from, and gives its
/// visible children their lengths.
fn set_weights(node: &mut Node, shown: &[(Node, f32)]) {
    let Node::Split { children, .. } = node else {
        return;
    };
    let lengths: Vec<f32> = children
        .iter()
        .map(|(child, _)| {
            let ids = child.panes();
            shown.iter().filter(|(s, _)| ids.contains(&s.panes()[0])).map(|(_, w)| w).sum()
        })
        .collect();
    if lengths.iter().filter(|l| **l > 0.0).count() < 2 {
        if let Some(i) = lengths.iter().position(|l| *l > 0.0) {
            set_weights(&mut children[i].0, shown);
        }
        return;
    }
    let visible = |i: &usize| lengths[*i] > 0.0;
    for i in (0..children.len()).filter(visible) {
        children[i].1 = lengths[i];
    }
}

/// The panes, the most important first.
fn ranked(panes: &Panes) -> Vec<PaneId> {
    let mut ids = panes.ids();
    ids.sort_by_key(|id| main_item(panes, *id).map_or(u8::MAX, Item::rank));
    ids
}

/// A pane's most important tab, which its rank goes by.
fn main_item(panes: &Panes, id: PaneId) -> Option<Item> {
    panes.pane(id)?.items.iter().copied().min_by_key(|i| i.rank())
}

/// What the panes are fitted by.
struct Room<'a> {
    panes: &'a Panes,
    gap: f32,
    /// Only two panes are left, so a list beside the player may be short.
    tight: bool,
}

impl Room<'_> {
    fn pane_min(&self, id: PaneId) -> Vec2 {
        let items = self.panes.pane(id).map(|p| p.items.as_slice()).unwrap_or_default();
        let list = |i: &Item| matches!(i, Item::Queue | Item::Playlist);
        if self.tight && !items.is_empty() && items.iter().all(list) {
            return vec2(Item::Queue.min_size().x, SHORT_LIST);
        }
        items.iter().fold(vec2(300.0, 150.0), |min, i| min.max(i.min_size()))
    }
}

fn min_size(node: &Node, room: &Room) -> Vec2 {
    let (dir, children) = match node {
        Node::Leaf(id) => return room.pane_min(*id),
        Node::Split { dir, children } => (dir, children),
    };
    let gaps = room.gap * (children.len() - 1) as f32;
    let mins = children.iter().map(|(c, _)| min_size(c, room));
    match dir {
        Dir::Right => mins.fold(vec2(gaps, 0.0), |a, m| vec2(a.x + m.x, a.y.max(m.y))),
        Dir::Down => mins.fold(vec2(0.0, gaps), |a, m| vec2(a.x.max(m.x), a.y + m.y)),
    }
}

/// Notes the lengths of the user's layout in a window this big: new splits'
/// shares become lengths, and the parts that grow are as long as they are now.
/// The others keep the lengths they were set to, even where there's no room.
pub fn settle(panes: &mut Panes, size: Vec2, gap: f32) {
    let mut tree = panes.tree.clone();
    settle_node(&mut tree, &Room { panes, gap, tight: false }, size);
    panes.tree = tree;
}

fn settle_node(node: &mut Node, room: &Room, size: Vec2) {
    let lengths = lengths(node, room, size, true);
    let grows = growing(node, room.panes);
    let Node::Split { dir, children } = node else {
        return;
    };
    let shares = children.iter().map(|(_, w)| w).sum::<f32>() < SHARES;
    for (i, ((child, weight), length)) in children.iter_mut().zip(lengths).enumerate() {
        if shares || grows[i] {
            *weight = length;
        }
        settle_node(child, room, across(*dir, size, length));
    }
}

/// Sets the weights to the lengths `size` gives them. `own`: the user's
/// layout, whose weights are lengths.
fn fit(node: &mut Node, room: &Room, size: Vec2, own: bool) {
    let lengths = lengths(node, room, size, own);
    let Node::Split { dir, children } = node else {
        return;
    };
    for ((child, weight), length) in children.iter_mut().zip(lengths) {
        *weight = length;
        fit(child, room, across(*dir, size, length), own);
    }
}

/// The size of a child this long in a split of this size.
fn across(dir: Dir, size: Vec2, length: f32) -> Vec2 {
    match dir {
        Dir::Right => vec2(length, size.y),
        Dir::Down => vec2(size.x, length),
    }
}

/// How long each child of a split is, none under its least where they fit.
/// Those that don't grow are as long as they were set (the controls, in a
/// column, as low as they go), and those that do share the rest.
fn lengths(node: &Node, room: &Room, size: Vec2, own: bool) -> Vec<f32> {
    let Node::Split { dir, children } = node else {
        return Vec::new();
    };
    let along = |v: Vec2| if *dir == Dir::Right { v.x } else { v.y };
    let length = (along(size) - room.gap * (children.len() - 1) as f32).max(1.0);
    let mins: Vec<f32> = children.iter().map(|(c, _)| along(min_size(c, room))).collect();
    let weights: Vec<f32> = children.iter().map(|(_, w)| *w).collect();
    let shares = weights.iter().sum::<f32>() < SHARES;
    if *dir == Dir::Right && (shares || !own) {
        return share_out(&weights, &mins, length);
    }
    let set = match shares {
        true if own => share_out(&weights, &mins, length),
        true => mins.clone(),
        false => weights.clone(),
    };
    let (grows, squat) = (growing(node, room.panes), squat(node, room.panes));
    let wants: Vec<f32> =
        (0..mins.len()).map(|i| if squat[i] { mins[i] } else { set[i].max(mins[i]) }).collect();
    let of = |v: &[f32], growing: bool| -> Vec<f32> {
        v.iter().zip(&grows).filter(|(_, g)| **g == growing).map(|(v, _)| *v).collect()
    };
    let total = |v: Vec<f32>| v.iter().sum::<f32>();
    let least = total(of(&mins, true));
    let (kept, rest) = match length - total(of(&wants, false)) {
        rest if rest >= least => (of(&wants, false), rest),
        // No room for the lengths they were set to: shorter, for now.
        _ => (share_out(&of(&wants, false), &of(&mins, false), length - least), least),
    };
    let (mut kept, mut grown) =
        (kept.into_iter(), share_out(&of(&weights, true), &of(&mins, true), rest).into_iter());
    grows.iter().filter_map(|g| if *g { grown.next() } else { kept.next() }).collect()
}

/// Which children of a split are controls that stay as low as they go.
fn squat(node: &Node, panes: &Panes) -> Vec<bool> {
    let Node::Split { dir, children } = node else {
        return Vec::new();
    };
    let grows = growing(node, panes).into_iter();
    let squat = |(child, grows): (&(Node, f32), bool)| {
        *dir == Dir::Down && !grows && growth(&child.0, panes) <= CONTROLS
    };
    children.iter().zip(grows).map(squat).collect()
}

/// Whether the divider dragged between `before` and `after` was the top or
/// bottom of controls that stay as low as they go.
pub fn fixed_height_dragged(panes: &Panes, before: &Node, after: &Node) -> bool {
    let (Node::Split { children: old, .. }, Node::Split { children: new, .. }) = (before, after) else {
        return false;
    };
    let squat = squat(before, panes);
    old.iter().zip(new).zip(squat).any(|((a, b), squat)| {
        (squat && a.1 != b.1) || fixed_height_dragged(panes, &a.0, &b.0)
    })
}

/// Shares `length` by weight, but gives each at least its least.
fn share_out(weights: &[f32], mins: &[f32], length: f32) -> Vec<f32> {
    let mut at_least = vec![false; mins.len()];
    loop {
        let sum = |of: &[f32], least: bool| -> f32 {
            of.iter().zip(&at_least).filter(|(_, l)| **l == least).map(|(v, _)| v).sum()
        };
        let (left, weight) = (length - sum(mins, true), sum(weights, false));
        let shares: Vec<f32> = (0..mins.len())
            .map(|i| if at_least[i] { mins[i] } else { left * weights[i] / weight })
            .collect();
        let small: Vec<usize> = (0..mins.len()).filter(|i| !at_least[*i] && shares[*i] < mins[*i]).collect();
        if small.is_empty() {
            return shares;
        }
        if small.len() == at_least.iter().filter(|l| !**l).count() {
            return mins.to_vec();
        }
        small.into_iter().for_each(|i| at_least[i] = true);
    }
}

/// Which children of a split take the room a bigger window gives it: one of a
/// row's, and all the lists of a column's.
fn growing(node: &Node, panes: &Panes) -> Vec<bool> {
    let Node::Split { dir, children } = node else {
        return Vec::new();
    };
    let growths: Vec<u8> = children.iter().map(|(c, _)| growth(c, panes)).collect();
    let most = growths.iter().copied().max().unwrap_or(0);
    let last = growths.iter().rposition(|g| *g == most);
    (0..growths.len())
        .map(|i| match dir {
            Dir::Down if most >= LIST => growths[i] >= LIST,
            _ => Some(i) == last,
        })
        .collect()
}

/// The growth of the readiest part in `node`.
fn growth(node: &Node, panes: &Panes) -> u8 {
    let ids = node.panes();
    let items = ids.iter().filter_map(|id| panes.pane(*id)).flat_map(|p| &p.items);
    items.map(|i| i.growth()).max().unwrap_or(0)
}

/// Whether two trees differ only in sizes.
fn same_shape(a: &Node, b: &Node) -> bool {
    match (a, b) {
        (Node::Leaf(a), Node::Leaf(b)) => a == b,
        (Node::Split { dir: d, children: a }, Node::Split { dir: e, children: b }) => {
            d == e && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_shape(&a.0, &b.0))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Item::*;

    fn items(panes: &Panes) -> Vec<Vec<Item>> {
        panes.ids().iter().map(|id| panes.pane(*id).unwrap().items.clone()).collect()
    }

    /// The parts shown in a window this big, and each pane's size.
    fn shown(panes: &Panes, size: Vec2) -> Vec<Item> {
        let arranged = arrange(panes, size, 1.0, None);
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut items = Vec::new();
        for (id, rect) in arranged.tree.layout(area, 1.0).0 {
            let min = Room { panes, gap: 1.0, tight: arranged.hidden.len() == 3 }.pane_min(id);
            assert!(rect.width() >= min.x - 1.0 && rect.height() >= min.y - 1.0, "{id} at {size:?}: {rect:?}");
            items.push(main_item(panes, id).unwrap());
        }
        items.sort_by_key(|i| i.rank());
        items
    }

    #[test]
    fn shrinking_drops_the_least_important_first_down_to_the_player() {
        let panes = default_panes();
        let order = [Player, Queue, Library, Waveform, Equalizer];
        assert_eq!(shown(&panes, vec2(1285.0, 793.0)), order);
        assert_eq!(shown(&panes, least_size(&panes)), [Player]);
        // A mini player only a little taller has room for a track of the queue.
        assert_eq!(shown(&panes, vec2(582.0, 331.0)), [Player]);
        assert_eq!(shown(&panes, vec2(582.0, 332.0)), [Player, Queue]);
        // At every size what's shown is the most important few, and a smaller
        // window never shows more.
        for w in (582..1500).step_by(25) {
            for h in (216..1200).step_by(25) {
                let size = vec2(w as f32, h as f32);
                let now = shown(&panes, size);
                assert_eq!(now, order[..now.len()], "{size:?}");
                assert!(shown(&panes, size + vec2(25.0, 0.0)).len() >= now.len(), "{size:?}");
                assert!(shown(&panes, size + vec2(0.0, 25.0)).len() >= now.len(), "{size:?}");
            }
        }
    }

    #[test]
    fn a_window_with_room_keeps_the_users_layout() {
        let panes = default_panes();
        let arranged = arrange(&panes, vec2(1600.0, 1100.0), 1.0, None);
        assert!(!arranged.is_compact());
        assert!(same_shape(&arranged.tree, &panes.tree));
    }

    #[test]
    fn dragging_a_divider_cant_squash_a_pane() {
        let size = vec2(1285.0, 793.0);
        for ratio in [0.1, 0.9] {
            for (path, index) in [(&[][..], 0), (&[0], 0), (&[0], 1), (&[1], 0)] {
                let mut panes = default_panes();
                panes.tree.set_ratio(path, index, ratio);
                // `shown` checks every pane against its least size.
                assert_eq!(shown(&panes, size).len(), 5);
            }
        }
    }

    #[test]
    fn the_player_only_stretches_down_when_its_alone() {
        let panes = default_panes();
        let player = panes.find(Player).unwrap();
        let height = |size: Vec2| {
            let tree = arrange(&panes, size, 1.0, None).tree;
            let tiles = tree.layout(egui::Rect::from_min_size(egui::Pos2::ZERO, size), 1.0).0;
            tiles.iter().find(|(id, _)| *id == player).unwrap().1.height()
        };
        for size in [vec2(1566.0, 1024.0), vec2(1000.0, 700.0), vec2(590.0, 900.0), vec2(582.0, 500.0)] {
            assert!((height(size) - Player.min_size().y).abs() < 0.1, "{size:?}");
        }
        assert_eq!(height(vec2(883.0, 320.0)), 320.0);
    }

    #[test]
    fn dragging_the_controls_heights_is_told_from_other_dividers() {
        let panes = default_panes();
        let before = arrange(&panes, vec2(1566.0, 1024.0), 1.0, None).tree;
        for (path, index, fixed) in [(&[0][..], 0, true), (&[0], 1, true), (&[], 0, false), (&[1], 0, false)] {
            let mut after = before.clone();
            after.set_ratio(path, index, 0.6);
            assert_eq!(fixed_height_dragged(&panes, &before, &after), fixed, "{path:?} {index}");
        }
    }

    /// Each part's height in the user's layout in a window this high.
    fn heights(panes: &mut Panes, window: f32) -> impl Fn(Item) -> f32 {
        let size = vec2(1600.0, window);
        settle(panes, size, 1.0);
        let tree = arrange(panes, size, 1.0, None).tree;
        let tiles = tree.layout(egui::Rect::from_min_size(egui::Pos2::ZERO, size), 1.0).0;
        let panes = panes.clone();
        move |item| {
            let id = panes.find(item).unwrap();
            tiles.iter().find(|(i, _)| *i == id).unwrap().1.height().round()
        }
    }

    #[test]
    fn a_taller_window_grows_the_lists_only() {
        let mut panes = default_panes();
        for window in [793.0, 1024.0, 1400.0, 700.0, 1100.0] {
            let height = heights(&mut panes, window);
            assert_eq!((height(Player), height(Equalizer), height(Waveform)), (216.0, 292.0, 200.0), "{window}");
            assert_eq!(height(Queue), window - 2.0 - 216.0 - 292.0);
            assert_eq!(height(Library), window - 1.0 - 200.0);
        }
        // Without a list in the column, the equalizer has to.
        panes.remove(Queue);
        panes.remove(Playlist);
        let height = heights(&mut panes, 1024.0);
        assert_eq!((height(Player), height(Equalizer)), (216.0, 1024.0 - 1.0 - 216.0));
    }

    #[test]
    fn two_lists_in_a_column_both_grow() {
        let mut panes = default_panes();
        panes.move_item(Playlist, panes.find(Queue).unwrap(), Some(Side::Bottom));
        let height = heights(&mut panes, 1200.0);
        assert_eq!((height(Player), height(Equalizer)), (216.0, 292.0));
        assert!((height(Queue) - height(Playlist)).abs() <= 1.0);
    }

    /// The width of `item`'s pane in    /// The width of `item`'s pane in a window this wide.
    fn width(panes: &mut Panes, item: Item, window: f32) -> f32 {
        let size = vec2(window, 900.0);
        settle(panes, size, 1.0);
        let tree = arrange(panes, size, 1.0, None).tree;
        let id = panes.find(item).unwrap();
        let tiles = tree.layout(egui::Rect::from_min_size(egui::Pos2::ZERO, size), 1.0).0;
        tiles.iter().find(|(i, _)| *i == id).unwrap().1.width()
    }

    #[test]
    fn a_wider_window_widens_the_library_and_not_the_players_column() {
        let mut panes = default_panes();
        for window in [1285.0, 1600.0, 2560.0, 1100.0, 1400.0] {
            assert!((width(&mut panes, Player, window) - COLUMN_WIDTH).abs() < 0.1, "{window}");
            assert!((width(&mut panes, Library, window) - (window - 1.0 - COLUMN_WIDTH)).abs() < 0.1);
        }
        // Dragged wider, it stays at that, also after a spell with no room for it.
        let size = vec2(1600.0, 900.0);
        let before = arrange(&panes, size, 1.0, None).tree;
        let mut after = before.clone();
        after.set_ratio(&[], 0, 700.0 / 1599.0);
        keep_sizes(&mut panes.tree, &before, &after);
        for (window, expected) in [(1600.0, 700.0), (2000.0, 700.0), (1100.0, 599.0), (1800.0, 700.0)] {
            assert!((width(&mut panes, Player, window) - expected).abs() < 0.1, "{window}");
        }
    }

    #[test]
    fn a_layout_kept_as_shares_becomes_widths() {
        let mut panes = default_panes();
        let Node::Split { children, .. } = &mut panes.tree else { panic!() };
        (children[0].1, children[1].1) = (0.44, 0.56);
        let first = width(&mut panes, Player, 1401.0);
        assert!((first - 616.0).abs() < 0.1);
        assert_eq!(width(&mut panes, Player, 2000.0), first);
    }

    #[test]
    fn sizes_dragged_with_panes_hidden_are_kept_in_the_whole_layout() {
        let mut panes = default_panes();
        let whole = panes.tree.clone();
        let mut before = panes.tree.clone();
        before.remove(panes.find(Equalizer).unwrap());
        let mut after = before.clone();
        after.set_ratio(&[1], 0, 0.5);
        keep_sizes(&mut panes.tree, &before, &after);
        let (Node::Split { children: now, .. }, Node::Split { children: whole, .. }) = (&panes.tree, &whole)
        else {
            panic!()
        };
        assert_eq!(now[0], whole[0], "the column with the hidden one is as it was");
        let Node::Split { children: side, .. } = &now[1].0 else { panic!() };
        assert_eq!((side[0].1, side[1].1), (396.0, 396.0));
    }

    #[test]
    fn closed_parts_reopen_where_they_belong() {
        for item in [Player, Equalizer, Library, Waveform] {
            let mut panes = default_panes();
            let before = items(&panes);
            panes.remove(item);
            assert!(!panes.contains(item));
            open(&mut panes, item);
            assert_eq!(items(&panes), before, "{item:?}");
        }
    }

    #[test]
    fn a_reopened_library_takes_the_whole_right_side() {
        let mut panes = default_panes();
        panes.remove(Library);
        panes.remove(Waveform);
        open(&mut panes, Library);
        let Node::Split { dir: Dir::Right, children } = &panes.tree else { panic!("{:?}", panes.tree) };
        assert_eq!(children.len(), 2);
        assert_eq!(children[1].0, Node::Leaf(panes.find(Library).unwrap()));
    }

    #[test]
    fn every_part_can_be_closed_and_opened_again() {
        let all = [Player, Equalizer, Queue, Playlist, Library, Waveform];
        for first in all {
            let mut panes = default_panes();
            all.iter().for_each(|i| panes.remove(*i));
            assert_eq!(items(&panes), [Vec::<Item>::new()]);
            open(&mut panes, first);
            for item in all.into_iter().filter(|i| *i != first) {
                open(&mut panes, item);
            }
            let mut open_items = items(&panes).concat();
            open_items.sort_by_key(|i| *i as u8);
            assert_eq!(open_items, all);
        }
    }

    #[test]
    fn the_layout_is_kept_in_the_config() {
        let mut config = crate::config::AppConfig::default();
        let mut panes = default_panes();
        panes.move_item(Playlist, panes.find(Library).unwrap(), None);
        config.panes = Some(panes.entry(Some));
        let text = toml::to_string_pretty(&config).unwrap();
        let back: crate::config::AppConfig = toml::from_str(&text).unwrap();
        assert_eq!(items(&restore(&back.panes.unwrap())), items(&panes));
    }
}
