//! The introduction a client and an engine exchange: which protocol versions
//! each speaks, and what the engine can do.

use confluence_api::{Capability, Response, Welcome, API_VERSION, MIN_API_VERSION};

/// What every engine can do beyond the base protocol. Only what is always
/// there: a capability that depends on how the process started (network
/// audio, say) belongs here only once `Welcome` can see that.
pub const CAPABILITIES: [Capability; 18] = [
    Capability::Meters,
    Capability::Plugins,
    Capability::Scenes,
    Capability::Scripts,
    Capability::Midi,
    Capability::AudioTap,
    Capability::Scriptlets,
    Capability::Soundboard,
    Capability::BuiltinEffects,
    Capability::EngineSettings,
    Capability::History,
    Capability::SceneRoutes,
    Capability::EffectChains,
    Capability::Macros,
    Capability::NetworkReach,
    Capability::PluginLibrary,
    Capability::Patching,
    Capability::Instruments,
];

/// The answer to [`confluence_api::Command::Hello`], or why the two cannot talk.
pub fn welcome(min_version: u16, max_version: u16) -> Response {
    if max_version < MIN_API_VERSION || min_version > API_VERSION {
        return Response::Error(format!(
            "this engine speaks API {MIN_API_VERSION}..{API_VERSION}; the client asked for {min_version}..{max_version}"
        ));
    }
    Response::Welcome(Welcome {
        version: API_VERSION,
        min_version: MIN_API_VERSION,
        max_version: API_VERSION,
        capabilities: CAPABILITIES.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_version_is_welcomed_with_every_capability() {
        let Response::Welcome(w) = welcome(1, u16::MAX) else { panic!("must welcome") };
        assert_eq!((w.version, w.min_version, w.max_version), (API_VERSION, MIN_API_VERSION, API_VERSION));
        assert_eq!(w.capabilities, CAPABILITIES);
    }

    #[test]
    fn a_client_out_of_range_is_refused() {
        assert!(matches!(welcome(1000, 2000), Response::Error(_)));
        assert!(matches!(welcome(0, MIN_API_VERSION - 1), Response::Error(_)));
    }
}
