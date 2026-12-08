//! The synthesis is an internal exchange, not a public conversation.
//!
//! Consolidate owns its public progress and publication product. Forward only
//! diagnostic and measurement sources from the synthesis dependencies; their
//! required products still travel through the ordinary component exchange.
use protocol::output::{Kind, Target};

pub fn targets(selected: &[Target]) -> Vec<Target> {
    const SURFACES: &[&str] = &[
        "error", "warning", "diagnostic", "run.stats", "turn.stats",
        "provider.dispatch", "provider.http", "provider.retry",
    ];
    selected.iter().filter_map(|target| {
        let mut target = target.clone();
        target.select.kinds.retain(|kind| matches!(kind,
            Kind::Error | Kind::Warning | Kind::Diagnostic | Kind::Data));
        if target.select.kinds.is_empty() { return None; }
        target.select.surfaces = SURFACES.iter()
            .filter(|surface| target.select.surfaces.is_empty()
                || target.select.surfaces.iter().any(|selected| selected == **surface))
            .map(|surface| (*surface).to_owned()).collect();
        if target.select.surfaces.is_empty() { return None; }
        Some(target)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::output::Selection;

    fn selected() -> Target {
        Target { id: "observer".into(), socket_path: "/tmp/observer.sock".into(),
            producer_sockets: Default::default(), select: Selection {
                kinds: vec![Kind::Error, Kind::Warning, Kind::Diagnostic, Kind::Data,
                    Kind::Text, Kind::Result, Kind::Lifecycle], ..Default::default()
            } }
    }

    #[test]
    fn internal_products_and_conversation_events_do_not_cross_the_boundary() {
        let outputs = targets(&[selected()]);
        let output = &outputs[0];
        for (kind, surface) in [(Kind::Text,"text"), (Kind::Result,"result"),
            (Kind::Lifecycle,"lifecycle"), (Kind::Lifecycle,"interaction.admitted"),
            (Kind::Data,"conversation.input"), (Kind::Data,"conversation.steering")] {
            assert!(!output.selects_surface("mrc-run", kind, surface));
        }
        assert!(output.selects_surface("mrc-run", Kind::Error, "error"));
        assert!(output.selects_surface("mrc-run", Kind::Data, "run.stats"));
        assert!(output.selects_surface("mrc-turn", Kind::Data, "provider.http"));
    }

    #[test]
    fn narrowing_preserves_routing_fields_and_never_broadens_a_selection() {
        let mut target = selected();
        target.producer_sockets.insert("mrc-run".into(), "/tmp/run.sock".into());
        target.select.components = vec!["mrc-run".into()];
        target.select.surfaces = vec!["run.stats".into(), "conversation.input".into()];
        target.select.fields = vec!["/turns".into()];
        let outputs = targets(&[target.clone()]);
        let output = &outputs[0];
        assert_eq!(output.id, target.id);
        assert_eq!(output.socket_path, target.socket_path);
        assert_eq!(output.producer_sockets, target.producer_sockets);
        assert_eq!(output.select.components, target.select.components);
        assert_eq!(output.select.fields, target.select.fields);
        assert_eq!(output.select.surfaces, ["run.stats"]);
        assert!(!output.selects_surface("mrc-turn", Kind::Data, "turn.stats"));
        target.select.surfaces = vec!["conversation.input".into()];
        assert!(targets(&[target]).is_empty());
        let mut target = selected();
        target.select.kinds = vec![Kind::Text, Kind::Result, Kind::Lifecycle];
        assert!(targets(&[target]).is_empty());
    }
}
