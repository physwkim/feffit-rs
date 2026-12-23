//! Curves of a group as NeXus programs know them, to draw them.

use super::ProjectError;
use super::tree::{Attribute, Group, Member, Value};

/// How many numbers `group` has at `place`, a section and a name, if any.
fn points(group: &Group, place: &str) -> Option<usize> {
    let (section, name) = place.split_once('/')?;
    match group.section(section).ok()?.members.get(name)? {
        Member::Data(data) => match &data.value {
            Value::Reals(values) => Some(values.len()),
            _ => None,
        },
        _ => None,
    }
}

/// That what `group` has at `place` is as long as `axis`, what it is drawn
/// against.
pub(super) fn as_long_as(group: &Group, place: &str, axis: &str) -> Result<(), ProjectError> {
    let (Some(found), wanted) = (points(group, place), points(group, axis)) else {
        return Ok(());
    };
    let problem = match wanted {
        Some(wanted) if wanted == found => return Ok(()),
        Some(wanted) => format!("has {found} points and {axis} {wanted}"),
        None => format!("is there without {axis}"),
    };
    Err(ProjectError::at(format!("/{place}"), problem))
}

/// Makes the section of `group` a plot of those of `drawn` that have a point,
/// the first of them the main one, against `axis`. Without any it is none.
pub(super) fn draw(group: &mut Group, section: &str, axis: &str, drawn: &[&str]) {
    let text = |text: &str| Attribute::Text(text.to_owned());
    let drawn: Vec<String> = drawn
        .iter()
        .filter(|name| points(group, &format!("{section}/{name}")) > Some(0))
        .map(|name| name.to_string())
        .collect();
    let Some(Member::Group(plot)) = group.members.get_mut(section) else {
        return;
    };
    let Some((signal, beside)) = drawn.split_first() else {
        let class = text("NXcollection");
        plot.attributes.insert("NX_class".to_owned(), class);
        return;
    };
    let (home, name) = axis.split_once('/').unwrap_or((section, axis));
    if home != section {
        let link = Member::Link(axis.to_owned());
        plot.members.insert(name.to_owned(), link);
    }
    plot.attributes.insert("signal".to_owned(), text(signal));
    plot.attributes.insert("axes".to_owned(), text(name));
    if !beside.is_empty() {
        let beside = Attribute::Texts(beside.to_vec());
        plot.attributes
            .insert("auxiliary_signals".to_owned(), beside);
    }
}
