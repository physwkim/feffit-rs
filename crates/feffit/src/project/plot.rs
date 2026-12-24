//! What a group says of its members, and its curves as NeXus programs know
//! them, to draw them.

use super::ProjectError;
use super::tree::{Attribute, Group, Link, Member, Value};

fn group_at<'a>(mut group: &'a mut Group, place: &str) -> Option<&'a mut Group> {
    for name in place.split('/').filter(|name| !name.is_empty()) {
        let Some(Member::Group(inner)) = group.members.get_mut(name) else {
            return None;
        };
        group = inner;
    }
    Some(group)
}

fn value<'a>(group: &'a Group, place: &str) -> Option<&'a Value> {
    match group.member(place)? {
        Member::Data(data) => Some(&data.value),
        Member::Group(_) | Member::Link(_) => None,
    }
}

/// How many values the list of `group` at `place` has, or each row of the
/// table there, if there is one.
fn points(group: &Group, place: &str) -> Option<usize> {
    match value(group, place)? {
        Value::Reals(values) => Some(values.len()),
        Value::Wholes(values) => Some(values.len()),
        Value::Texts(values) => Some(values.len()),
        Value::Grid(table) if table.rows() > 0 => Some(table.columns()),
        _ => None,
    }
}

/// For the function a [`record!`](crate::record) names after `with`. A place
/// is the way to a member from the record's group, as in `"chi_k/chi"`, or
/// `"fit/chi_k/chi"` for one of the record in the field `fit`.
impl Group {
    /// Refuses the list at `place`, or a table with its rows, unless it is as
    /// long as the list at `axis`, what it is drawn against or stands beside.
    /// Where there is none, as of a field that is not set, nothing is refused.
    pub fn check_length(&self, place: &str, axis: &str) -> Result<(), ProjectError> {
        let (Some(found), wanted) = (points(self, place), points(self, axis)) else {
            return Ok(());
        };
        let problem = match wanted {
            Some(wanted) if wanted == found => return Ok(()),
            Some(wanted) => format!("has {found} points and {axis} {wanted}"),
            None => format!("is there without {axis}"),
        };
        Err(ProjectError::at(format!("/{place}"), problem))
    }

    /// How many values each of its lists has, which are the columns of a table.
    /// One of another length than the first is refused.
    pub fn rows(&self) -> Result<usize, ProjectError> {
        let names = self.members.keys();
        let mut columns = names.filter_map(|name| Some((name, points(self, name)?)));
        let Some((first, rows)) = columns.next() else {
            return Ok(0);
        };
        match columns.find(|&(_, found)| found != rows) {
            Some((name, found)) => {
                let problem = format!("has {found} rows, and {first} {rows}");
                Err(ProjectError::at(format!("/{name}"), problem))
            }
            None => Ok(rows),
        }
    }

    /// Puts what each row of the table at `place` is beside it, as the member
    /// `labels`. Where there is no table, nothing is put.
    pub fn label_rows(&mut self, place: &str, labels: &[&str]) -> Result<(), ProjectError> {
        let Some(Value::Grid(table)) = value(self, place) else {
            return Ok(());
        };
        if table.rows() != labels.len() {
            let problem = format!("has {} rows for {} labels", table.rows(), labels.len());
            return Err(ProjectError::at(format!("/{place}"), problem));
        }
        let labels = labels.iter().map(|label| label.to_string()).collect();
        let (home, _) = place.rsplit_once('/').unwrap_or_default();
        if let Some(home) = group_at(self, home) {
            let labels = Value::Texts(labels).into();
            home.members.insert("labels".to_owned(), labels);
        }
        Ok(())
    }

    /// Gives the value at `place` the attribute `name`, such as `units`. Where
    /// there is none, as of a field that is not set, nothing is said.
    pub fn describe(&mut self, place: &str, name: &str, text: &str) {
        let (attribute, text) = (name.to_owned(), Attribute::Text(text.to_owned()));
        let (home, name) = place.rsplit_once('/').unwrap_or(("", place));
        if let Some(Member::Data(data)) =
            group_at(self, home).and_then(|home| home.members.get_mut(name))
        {
            data.attributes.insert(attribute, text);
        }
    }

    /// Makes `section` an NXdata, a plot to other programs, of its members
    /// `drawn`, the main one first, against the list at `axis`, wherever that
    /// is. A main one that is a table is a map, each row a line of it. A curve
    /// without a point is left out, and a section without a curve becomes an
    /// NXcollection. The first plot is the `default` of each group it is in.
    pub fn plot(&mut self, section: &str, axis: &str, drawn: &[&str]) {
        let text = |text: &str| Attribute::Text(text.to_owned());
        let drawn: Vec<String> = drawn
            .iter()
            .filter(|name| points(self, &format!("{section}/{name}")) > Some(0))
            .map(|name| name.to_string())
            .collect();
        let table = drawn.first().is_some_and(|main| {
            matches!(
                value(self, &format!("{section}/{main}")),
                Some(Value::Grid(_))
            )
        });
        let Some(plot) = group_at(self, section) else {
            return;
        };
        let Some((signal, beside)) = drawn.split_first() else {
            let class = text("NXcollection");
            plot.attributes.insert("NX_class".to_owned(), class);
            return;
        };
        let (home, name) = match axis.rsplit_once('/') {
            Some((home, name)) => (Some(home), name),
            None => (None, axis),
        };
        if home != Some(section) {
            let link = Member::Link(Link::new(&format!("{section}/{name}"), axis));
            plot.members.insert(name.to_owned(), link);
        }
        let class = text("NXdata");
        plot.attributes.insert("NX_class".to_owned(), class);
        plot.attributes.insert("signal".to_owned(), text(signal));
        // The rows of a table have no axis, which is said with a point.
        let axes = if table {
            Attribute::Texts(vec![".".to_owned(), name.to_owned()])
        } else {
            text(name)
        };
        plot.attributes.insert("axes".to_owned(), axes);
        if !beside.is_empty() {
            let beside = Attribute::Texts(beside.to_vec());
            plot.attributes
                .insert("auxiliary_signals".to_owned(), beside);
        }
        for (at, _) in section.match_indices('/').chain([(section.len(), "")]) {
            let (home, name) = section[..at]
                .rsplit_once('/')
                .unwrap_or(("", &section[..at]));
            if let Some(home) = group_at(self, home) {
                home.show_first(name);
            }
        }
    }
}
