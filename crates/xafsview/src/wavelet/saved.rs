//! The wavelet window in a project file: what it is set to. The map is computed
//! again from that.

use feffit::project::{Group, ProjectError, record};

use super::{BANDWIDTH, KWEIGHT, NR, RMAX, RMIN, WaveletParams, WaveletWindow};
use crate::project::{Part, within};

record! {
    struct WaveletParams: "NXparameters" {
        kweight,
        rmin in "angstrom",
        rmax in "angstrom",
        nr: number as "r_points",
        bandwidth,
    } with as_the_fields_take_them
}

fn as_the_fields_take_them(params: &WaveletParams, _: &mut Group) -> Result<(), ProjectError> {
    let WaveletParams {
        kweight,
        rmin,
        rmax,
        nr,
        bandwidth,
    } = params;
    within(&KWEIGHT, kweight, "/kweight")?;
    within(&RMIN, rmin, "/rmin")?;
    within(&RMAX, rmax, "/rmax")?;
    within(&NR, nr, "/r_points")?;
    within(&BANDWIDTH, bandwidth, "/bandwidth")
}

impl Part for WaveletWindow {
    const PLACE: &'static str = "wavelet";
    type Saved = WaveletParams;

    fn saved(&self) -> WaveletParams {
        let WaveletWindow {
            open: _,
            kweight,
            rmin,
            rmax,
            nr,
            bandwidth,
            shown: _,
            failed: _,
            view3d: _,
            scene: _,
        } = self;
        WaveletParams {
            kweight: *kweight,
            rmin: *rmin,
            rmax: *rmax,
            nr: *nr,
            bandwidth: *bandwidth,
        }
    }

    fn restore(&mut self, saved: WaveletParams) {
        let WaveletWindow {
            open: _,
            kweight,
            rmin,
            rmax,
            nr,
            bandwidth,
            shown,
            failed,
            view3d,
            scene,
        } = self;
        WaveletParams {
            kweight: *kweight,
            rmin: *rmin,
            rmax: *rmax,
            nr: *nr,
            bandwidth: *bandwidth,
        } = saved;
        shown.clear();
        failed.clear();
        *view3d = false;
        scene.clear();
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui;
    use eframe::egui_wgpu::RenderState;
    use feffit::project::{Member, Stored};
    use feffit::xasdata::XasGroup;

    use super::*;
    use crate::project::refused;
    use crate::project::stage::{Screen, Shown, Stage, opened, screen};
    use crate::session::Session;
    use crate::wavelet::morlet_cwt;

    impl Shown for WaveletWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = WaveletWindow::new(render_state);
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show(ui.ctx(), &session.groups, true);
        }
    }

    fn started() -> Screen<WaveletWindow> {
        let mut session = Session::new();
        session.add_group(XasGroup::from_mu("Cu", vec![1.0, 2.0], vec![0.1, 0.2]));
        screen(session)
    }

    const SET: WaveletParams = WaveletParams {
        kweight: 0,
        rmin: 1.0,
        rmax: 1.0,
        nr: 32,
        bandwidth: 2.5,
    };

    #[test]
    fn the_settings_come_back_without_the_map() {
        let mut h = started();
        opened(&mut h);
        h.state_mut().window.apply_mcp(SET);
        let told = |p: WaveletParams| format!("{p} {}", p.nr);
        let there = opened(&mut h);
        assert_eq!(told(there.state().window.params()), told(SET));

        let k: Vec<f64> = (0..200).map(|i| 0.05 * f64::from(i)).collect();
        let chi: Vec<f64> = k.iter().map(|k| (5.0 * k).sin()).collect();
        let params = WaveletParams { rmax: 6.0, ..SET };
        let map = morlet_cwt(&k, &chi, &params).unwrap();
        let Stage { window, session } = h.state_mut();
        window.apply_mcp(params);
        window.set_result(&session.groups, 0, params, map);
        window.view3d = true;
        assert!(window.result_csv(&session.groups).is_some());
        let saved = window.saved();
        window.restore(saved);
        assert!(window.result_csv(&session.groups).is_none());
        // As a program just started has it.
        opened(&mut h);
    }

    #[test]
    fn a_setting_no_field_takes_is_refused_at_its_place() {
        let h = started();
        let set = |name: &str, value: Result<Member, ProjectError>| {
            refused(&h.state().window, |part| {
                part.members.insert(name.to_owned(), value.unwrap());
            })
        };
        for (name, value, problem) in [
            ("kweight", 4.store(), "is 4, outside 0 to 3"),
            ("r_points", 31.store(), "is 31, outside 32 to 512"),
            (
                "r_points",
                i64::MAX.store(),
                "is 9223372036854775807, outside 32 to 512",
            ),
            ("bandwidth", f64::NAN.store(), "is NaN, outside 0.2 to 8"),
            ("rmin", 0.0.store(), "is 0, outside 0.1 to 4"),
            ("rmax", 10.5.store(), "is 10.5, outside 1 to 10"),
        ] {
            assert_eq!(
                set(name, value),
                format!("/project/wavelet/{name}: {problem}")
            );
        }
    }
}
