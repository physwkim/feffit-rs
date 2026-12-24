//! For the tests of the parts: a window over a session, as the user sees it.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use feffit::project::{Grid, Group, Member, Value};
use feffit::xasdata::Folders;

use super::{PROJECT, Part, all_taken, put_part, reopened, take_part};
use crate::session::Session;

/// A window that is a part.
pub trait Shown: Part + 'static {
    /// As in a program just started, but open.
    fn started(render_state: &RenderState) -> Self;

    fn shown(&mut self, ui: &mut egui::Ui, session: &Session);
}

pub struct Stage<P> {
    pub window: P,
    pub session: Session,
}

impl<P: Shown> eframe::App for Stage<P> {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.window.shown(ui, &self.session);
    }
}

pub type Screen<P> = Harness<'static, Stage<P>>;

pub fn screen<P: Shown>(session: Session) -> Screen<P> {
    let mut h = Harness::builder()
        .wgpu()
        .with_size(egui::vec2(1000.0, 1000.0))
        .build_eframe(|cc| {
            crate::fonts::install_fallback(&cc.egui_ctx);
            let window = P::started(cc.wgpu_render_state.as_ref().unwrap());
            Stage { window, session }
        });
    h.run();
    h
}

/// Every text, number and tick of the window.
pub fn said<P>(h: &Screen<P>) -> Vec<String> {
    let nodes = h.query_all_by(|_| true);
    let said = nodes.map(|node| {
        let node = node.accesskit_node();
        let text = [node.label(), node.value()].map(Option::unwrap_or_default);
        let (number, on) = (node.numeric_value(), node.toggled());
        format!("{text:?} {number:?} {on:?} {}", node.is_disabled())
    });
    said.collect()
}

/// What may become of a group a result is of, and what the result says then
/// with the label it had.
pub type Fate = (Option<&'static str>, fn(&mut Session, usize));

pub const FATES: [Fate; 4] = [
    (None, |_, _| {}),
    (None, |session, i| session.rename(i, "renamed".to_owned())),
    (Some("changed since the run: "), |session, i| {
        session.change(i, |group| group.mu[0] = 0.5);
    }),
    (Some("removed since the run: "), |session, i| {
        session.remove_group(i);
    }),
];

/// The marks of the results the window has are `mark` and nothing else.
pub fn is_marked<P>(h: &Screen<P>, mark: Option<&str>, label: &str) {
    let said = said(h);
    let marks: Vec<_> = said
        .iter()
        .filter(|t| t.contains("since the run"))
        .collect();
    let Some(mark) = mark else {
        assert!(marks.is_empty(), "{marks:?}");
        return;
    };
    let mark = format!("{mark}{label}");
    let only = !marks.is_empty() && marks.iter().all(|text| text.contains(&mark));
    assert!(only, "{mark}: {marks:?}");
}

/// The window and its session in a program that opened the file they are saved
/// to. Whatever the window said and drew it has to say and draw there.
pub fn opened<P: Shown>(h: &mut Screen<P>) -> Screen<P> {
    h.run();
    let Stage { window, session } = h.state();
    let mut root = Group::default();
    put_part(&mut root, window).unwrap();
    session.put(&mut root).unwrap();

    let mut file = reopened(&root);
    let session = Session::take(&mut file, Folders::default()).unwrap();
    let saved = take_part::<P>(&mut file).unwrap();
    all_taken(&file).unwrap();
    let mut other = screen::<P>(session);
    other.state_mut().window.restore(saved);
    other.run();

    assert_eq!(said(&other), said(h));
    let [there, here] = [&mut other, h].map(|h| h.render().unwrap().into_raw());
    // The letters are at other places of their texture, so a point on the edge
    // of one may be rounded the other way.
    let pairs = there.iter().zip(&here);
    let differing = pairs.filter(|(a, b)| a.abs_diff(**b) > 1).count();
    assert_eq!((there.len(), differing), (here.len(), 0), "pixels");
    let mut again = Group::default();
    put_part(&mut again, &other.state().window).unwrap();
    other.state().session.put(&mut again).unwrap();
    // As text, where a NaN is the same as another.
    assert!(format!("{again:?}") == format!("{root:?}"), "saved again");
    other
}

/// The name of the last member of a list of records, which has numbers for
/// names.
fn last_of_a_list(group: &Group) -> Option<&String> {
    let last = group.members.keys().next_back();
    last.filter(|name| name.parse::<usize>().is_ok())
}

/// What a file can have in the place of `member` that is of its kind: fewer of
/// what is listed, with a word on it, and other numbers.
fn others(member: &Member) -> (Vec<(&'static str, Member)>, Vec<Member>) {
    let wholes = (-1..6).chain([i64::MAX]);
    let reals = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0];
    let data = match member {
        Member::Link(_) => return Default::default(),
        Member::Group(group) => {
            let last = last_of_a_list(group).cloned();
            let mut fewer = group.clone();
            let gone = last.and_then(|last| fewer.members.remove(&last));
            let fewer = gone.map(|_| ("one fewer", fewer.into()));
            return (fewer.into_iter().collect(), Vec::new());
        }
        Member::Data(data) => data,
    };
    let with = |value: Value| {
        let mut data = data.clone();
        data.value = value;
        Member::Data(data)
    };
    let (mut fewer, mut odd) = (Vec::new(), Vec::new());
    match &data.value {
        Value::Flag(flag) => odd.push(with(Value::Flag(!flag))),
        Value::Whole(_) => odd.extend(wholes.map(|n| with(Value::Whole(n)))),
        Value::Real(_) => odd.extend(reals.map(|v| with(Value::Real(v)))),
        Value::Text(_) | Value::Bytes(_) => {}
        Value::Texts(texts) => {
            if let Some((_, rest)) = texts.split_last() {
                fewer.push(("one fewer", with(Value::Texts(rest.to_vec()))));
            }
        }
        Value::Wholes(values) => {
            if let Some((_, rest)) = values.split_last() {
                fewer.push(("one fewer", with(Value::Wholes(rest.to_vec()))));
                let last = |n| with(Value::Wholes([rest, &[n]].concat()));
                odd.extend(wholes.map(last));
            }
        }
        Value::Reals(values) => {
            if let Some((_, rest)) = values.split_last() {
                fewer.push(("one fewer", with(Value::Reals(rest.to_vec()))));
                fewer.push(("none", with(Value::Reals(Vec::new()))));
                let last = |v| with(Value::Reals([rest, &[v]].concat()));
                odd.extend(reals.map(last));
                odd.push(with(Value::Reals(vec![f64::NAN; values.len()])));
            }
        }
        Value::Grid(table) => {
            let (rows, columns) = (table.rows(), table.columns());
            let part = |rows: usize, columns: usize| {
                let lines = (0..rows).map(|i| &table.values()[i * table.columns()..][..columns]);
                let values = lines.flatten().copied().collect();
                Grid::new(rows, columns, values).unwrap()
            };
            if rows > 0 {
                fewer.push(("a row fewer", with(Value::Grid(part(rows - 1, columns)))));
            }
            if columns > 0 {
                fewer.push(("a column fewer", with(Value::Grid(part(rows, columns - 1)))));
            }
            let nans = vec![f64::NAN; rows * columns];
            let nans = Grid::new(rows, columns, nans).unwrap();
            odd.push(with(Value::Grid(nans)));
        }
    }
    (fewer, odd)
}

/// Everything in `group`, of a list of records the last.
fn places(group: &Group, home: &str, found: &mut Vec<String>) {
    let last = last_of_a_list(group);
    for (name, member) in &group.members {
        if last.is_some_and(|last| last != name) {
            continue;
        }
        let place = format!("{home}/{name}");
        if let Member::Group(group) = member {
            places(group, &place, found);
        }
        found.push(place);
    }
}

fn at<'a>(root: &'a mut Group, place: &str) -> &'a mut Member {
    let (home, name) = place.rsplit_once('/').unwrap();
    let mut group = root;
    for name in home.split('/').skip(1) {
        let Some(Member::Group(inner)) = group.members.get_mut(name) else {
            panic!("no group in {place}");
        };
        group = inner;
    }
    group.members.get_mut(name).unwrap()
}

/// Puts [`others`] in the place of everything the file has of the window, one
/// at a time. Each has to be refused with a place in the window's part, or the
/// window must show it, and `then` do what it does with it, without a panic.
/// Returns the lists that were taken with fewer in them.
pub fn damaged<P: Shown>(h: &mut Screen<P>, mut then: impl FnMut(&mut P, &Session)) -> Vec<String> {
    let part = format!("/{PROJECT}/{}", P::PLACE);
    let mut root = Group::default();
    put_part(&mut root, &h.state().window).unwrap();
    let mut found = Vec::new();
    places(&root, "", &mut found);
    let mut taken = Vec::new();
    // To draw a quarter of the points.
    h.set_pixels_per_point(0.5);
    for place in found.iter().filter(|place| place.starts_with(&part)) {
        let (fewer, odd) = others(at(&mut root, place));
        let fewer = fewer.into_iter().map(|(how, member)| (Some(how), member));
        for (how, member) in fewer.chain(odd.into_iter().map(|member| (None, member))) {
            let mut damaged = root.clone();
            *at(&mut damaged, place) = member;
            match take_part::<P>(&mut damaged) {
                Err(e) => {
                    let e = e.to_string();
                    assert!(e.starts_with(&part), "{place}: {e}");
                }
                Ok(saved) => {
                    h.state_mut().window.restore(saved);
                    h.step();
                    h.render().unwrap();
                    let Stage { window, session } = h.state_mut();
                    then(window, session);
                    let place = place.trim_start_matches(&part).trim_start_matches('/');
                    taken.extend(how.map(|how| format!("{place}: {how}")));
                }
            }
        }
    }
    let saved = take_part::<P>(&mut root).unwrap();
    h.state_mut().window.restore(saved);
    taken
}
