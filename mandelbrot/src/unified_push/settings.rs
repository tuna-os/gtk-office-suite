use url::Url;

use super::PushSettings;

/// The gateway URL the user typed is not an `https` URL.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InvalidGateway;

/// The push gateway URL the user typed. Empty means that push is off.
pub(crate) fn gateway_url(input: &str) -> Result<Option<Url>, InvalidGateway> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    Url::parse(input)
        .ok()
        .filter(|url| url.scheme() == "https")
        .map(Some)
        .ok_or(InvalidGateway)
}

/// What Account Settings should display for the saved push choices.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DisplaySettings {
    pub(crate) available_distributors: Vec<String>,
    pub(crate) distributors: Vec<String>,
    pub(crate) selected_distributor: Option<String>,
    pub(crate) gateway: String,
    pub(crate) enabled: bool,
    pub(crate) distributor_found: bool,
}

/// Restore enabled registrations, but prefer the user's saved choices after
/// push was disabled and its pusher deletion is still pending.
pub(crate) fn restore(
    mut distributors: Vec<String>,
    preferred_distributor: String,
    preferred_gateway: String,
    saved: Option<PushSettings>,
) -> DisplaySettings {
    let available_distributors = distributors.clone();
    let distributor_found = !available_distributors.is_empty();
    let registration = saved.filter(|settings| settings.enabled);
    let enabled = registration.is_some();
    let selected_distributor = registration
        .as_ref()
        .map(|settings| settings.distributor.clone())
        .or_else(|| (!preferred_distributor.is_empty()).then_some(preferred_distributor));
    let gateway = registration.map_or(preferred_gateway, |settings| settings.gateway);

    if let Some(distributor) = selected_distributor.as_ref()
        && !distributor.is_empty()
        && !distributors.iter().any(|name| name == distributor)
    {
        distributors.push(distributor.clone());
    }

    DisplaySettings {
        available_distributors,
        distributor_found,
        distributors,
        selected_distributor,
        gateway,
        enabled,
    }
}

/// The selected row for the restored distributor, if it is in the list.
pub(crate) fn selected_index(distributors: &[String], selected: Option<&str>) -> Option<u32> {
    let position = distributors
        .iter()
        .position(|name| Some(name.as_str()) == selected)?;
    u32::try_from(position).ok()
}

/// Whether the switch can be turned on for the currently selected distributor.
pub(crate) fn can_enable(distributor_available: bool, gateway: &str) -> bool {
    distributor_available && gateway_url(gateway).is_ok_and(|url| url.is_some())
}

/// Sensitivity of the switch, retaining the ability to turn an enabled
/// registration off even if its distributor is no longer running.
pub(crate) fn switch_sensitive(
    loading: bool,
    enabled: bool,
    distributor_available: bool,
    gateway: &str,
) -> bool {
    !loading && (enabled || can_enable(distributor_available, gateway))
}

/// Keep the switch off when registration fails.
pub(crate) fn enabled_after_attempt<E>(result: &Result<(), E>) -> bool {
    result.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_distributor_leaves_push_switch_insensitive() {
        let settings = restore(Vec::new(), String::new(), String::new(), None);

        assert!(!settings.distributor_found);
        assert!(!switch_sensitive(
            false,
            settings.enabled,
            settings.distributor_found,
            &settings.gateway
        ));
    }

    #[test]
    fn invalid_gateway_leaves_push_switch_insensitive() {
        let settings = restore(
            vec!["org.unifiedpush.Distributor.test".to_owned()],
            "org.unifiedpush.Distributor.test".to_owned(),
            "http://gateway.example.org".to_owned(),
            None,
        );

        assert!(!switch_sensitive(
            false,
            settings.enabled,
            settings.distributor_found,
            &settings.gateway
        ));
    }

    #[test]
    fn enable_failure_leaves_push_disabled() {
        let failed: Result<(), &str> = Err("registration failed");
        let succeeded: Result<(), &str> = Ok(());

        assert!(!enabled_after_attempt(&failed));
        assert!(enabled_after_attempt(&succeeded));
    }

    #[test]
    fn enabled_registration_restores_saved_choices() {
        let settings = restore(
            vec!["org.unifiedpush.Distributor.test".to_owned()],
            String::new(),
            String::new(),
            Some(PushSettings {
                enabled: true,
                distributor: "org.unifiedpush.Distributor.test".to_owned(),
                gateway: "https://gateway.example.org".to_owned(),
            }),
        );

        assert!(settings.enabled);
        assert_eq!(
            settings.selected_distributor.as_deref(),
            Some("org.unifiedpush.Distributor.test")
        );
        assert_eq!(
            selected_index(
                &settings.distributors,
                settings.selected_distributor.as_deref()
            ),
            Some(0)
        );
        assert_eq!(settings.gateway, "https://gateway.example.org");
    }

    #[test]
    fn disabled_registration_does_not_override_newer_choices() {
        let settings = restore(
            Vec::new(),
            "org.unifiedpush.Distributor.new".to_owned(),
            "https://new-gateway.example.org".to_owned(),
            Some(PushSettings {
                enabled: false,
                distributor: "org.unifiedpush.Distributor.old".to_owned(),
                gateway: "https://old-gateway.example.org".to_owned(),
            }),
        );

        assert!(!settings.enabled);
        assert_eq!(
            settings.selected_distributor.as_deref(),
            Some("org.unifiedpush.Distributor.new")
        );
        assert_eq!(settings.gateway, "https://new-gateway.example.org");
    }

    #[test]
    fn saved_but_unavailable_distributor_can_still_be_disabled() {
        let settings = restore(
            Vec::new(),
            String::new(),
            String::new(),
            Some(PushSettings {
                enabled: true,
                distributor: "org.unifiedpush.Distributor.old".to_owned(),
                gateway: "https://gateway.example.org".to_owned(),
            }),
        );

        assert!(!settings.distributor_found);
        assert!(switch_sensitive(
            false,
            settings.enabled,
            settings.distributor_found,
            &settings.gateway
        ));
    }
}
