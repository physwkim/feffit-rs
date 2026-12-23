//! For the tests of the parts: a window over a session, as the user sees it.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use feffit::project::Group;
use feffit::xasdata::Folders;

use super::{Part, all_taken, put_part, reopened, take_part};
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

/// The window and its session in a program that opened the file they are saved
/// to. Whatever the window said and drew it has to say and draw there.
pub fn opened<P: Shown>(h: &mut Screen<P>) -> Screen<P> {
    h.run();
    let Stage { window, session } = h.state();
    let mut root = Group::default();
    session.put(&mut root).unwrap();
    put_part(&mut root, window).unwrap();

    let mut file = reopened(&root);
    let session = Session::take(&mut file, Folders::default()).unwrap();
    let saved = take_part::<P>(&mut file).unwrap();
    all_taken(&file).unwrap();
    let mut other = screen::<P>(session);
    other.state_mut().window.restore(saved);
    other.run();

    assert_eq!(said(&other), said(h));
    let [there, here] = [&mut other, h].map(|h| h.render().unwrap().into_raw());
    let differing = there.iter().zip(&here).filter(|(a, b)| a != b).count();
    assert_eq!((there.len(), differing), (here.len(), 0), "pixels");
    let mut again = Group::default();
    other.state().session.put(&mut again).unwrap();
    put_part(&mut again, &other.state().window).unwrap();
    // As text, where a NaN is the same as another.
    assert!(format!("{again:?}") == format!("{root:?}"), "saved again");
    other
}
