//! Per-app media control through the Windows media sessions (SMTC).
//!
//! `media_play_pause` sends a global media key, which every player answers, so a
//! game's music and Spotify both react. Here the deck asks the media session
//! owned by one specific app to play, pause or skip, and leaves every other
//! player alone.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// What the deck should call this app: `SpotifyAB.SpotifyMusic_…!Spotify` and
/// `C:\…\Spotify.exe` both become `Spotify`.
fn friendly_app(app_id: &str) -> String {
    let tail = app_id.rsplit(['!', '\\', '/']).next().unwrap_or(app_id);
    let trimmed = tail.trim();
    let without_exe = match trimmed.to_ascii_lowercase().strip_suffix(".exe") {
        Some(_) => &trimmed[..trimmed.len() - 4],
        None => trimmed,
    };
    if without_exe.is_empty() {
        app_id.to_string()
    } else {
        without_exe.to_string()
    }
}

/// True when a session's app id names the app the user typed. The id is either
/// an executable (`chrome.exe`) or a packaged AUMID (`SpotifyAB.SpotifyMusic…`),
/// so both are compared as substrings of each other.
fn app_matches(app_id: &str, target: &str) -> bool {
    let id = app_id.to_ascii_lowercase();
    let wanted = target
        .trim()
        .trim_end_matches(".exe")
        .to_ascii_lowercase();
    !wanted.is_empty()
        && (id.contains(&wanted) || friendly_app(app_id).to_ascii_lowercase().contains(&wanted))
}

/// The friendly names of the apps that have a media session right now, so the
/// editor can offer them in a list instead of asking the user to type a name.
/// Empty when nothing is playing (or when Windows has no session manager yet).
pub fn apps() -> Result<Vec<String>, String> {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = list_apps();
    if com {
        unsafe { CoUninitialize() };
    }
    result
}

fn list_apps() -> Result<Vec<String>, String> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .map_err(|error| format!("Windows media sessions are unavailable: {}", error.message()))?
        .get()
        .map_err(|error| error.message())?;

    let sessions = manager.GetSessions().map_err(|error| error.message())?;
    let count = sessions.Size().map_err(|error| error.message())?;

    let mut names: Vec<String> = Vec::new();
    for index in 0..count {
        let session = sessions.GetAt(index).map_err(|error| error.message())?;
        let app_id = session
            .SourceAppUserModelId()
            .map(|id| id.to_string())
            .unwrap_or_default();
        if app_id.trim().is_empty() {
            continue;
        }
        let label = friendly_app(&app_id);
        let lower = label.to_ascii_lowercase();
        if !names.iter().any(|name| name.to_ascii_lowercase() == lower) {
            names.push(label);
        }
    }
    names.sort_by_key(|name| name.to_ascii_lowercase());
    Ok(names)
}

/// Plays, pauses or skips the media session owned by `target`.
///
/// `command` is `toggle`, `play`, `pause`, `next` or `previous`; anything else
/// means `toggle`.
pub fn control(target: &str, command: &str) -> Result<String, String> {
    let wanted = target.trim().to_string();
    if wanted.is_empty() {
        return Err("Choose the app that plays your music".to_string());
    }

    // The action runs on its own thread: give it an apartment so the WinRT
    // calls below have one, and take it down again only if we made it.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = run(&wanted, command);
    if com {
        unsafe { CoUninitialize() };
    }
    result
}

fn run(target: &str, command: &str) -> Result<String, String> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .map_err(|error| format!("Windows media sessions are unavailable: {}", error.message()))?
        .get()
        .map_err(|error| error.message())?;

    let sessions = manager.GetSessions().map_err(|error| error.message())?;
    let count = sessions.Size().map_err(|error| error.message())?;

    // A browser can own several sessions (one per tab that plays audio): prefer
    // the one that is playing right now.
    let mut chosen: Option<(GlobalSystemMediaTransportControlsSession, String)> = None;
    for index in 0..count {
        let session = sessions.GetAt(index).map_err(|error| error.message())?;
        let app_id = session
            .SourceAppUserModelId()
            .map(|id| id.to_string())
            .unwrap_or_default();
        if !app_matches(&app_id, target) {
            continue;
        }

        let playing = session
            .GetPlaybackInfo()
            .and_then(|info| info.PlaybackStatus())
            .map(|status| status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
            .unwrap_or(false);
        let label = friendly_app(&app_id);

        if playing {
            chosen = Some((session, label));
            break;
        }
        if chosen.is_none() {
            chosen = Some((session, label));
        }
    }

    let Some((session, label)) = chosen else {
        return Err(format!(
            "No media session for \"{}\" — open it and start a song first",
            target
        ));
    };

    let command = command.trim().to_ascii_lowercase();
    let (action, accepted) = match command.as_str() {
        "play" => ("play", session.TryPlayAsync()),
        "pause" => ("pause", session.TryPauseAsync()),
        "next" => ("skip to the next track", session.TrySkipNextAsync()),
        "previous" => ("go back a track", session.TrySkipPreviousAsync()),
        _ => ("play / pause", session.TryTogglePlayPauseAsync()),
    };

    let accepted = accepted
        .map_err(|error| error.message())?
        .get()
        .map_err(|error| error.message())?;

    if !accepted {
        return Err(format!("{} refused to {}", label, action));
    }
    Ok(format!("{}: {}", label, action))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_friendly_names_from_sessions() {
        assert_eq!(friendly_app("Spotify.exe"), "Spotify");
        assert_eq!(
            friendly_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "Spotify"
        );
        assert_eq!(friendly_app(r"C:\Program Files\Sonora\Sonora.exe"), "Sonora");
    }

    #[test]
    fn matches_the_app_the_user_typed() {
        assert!(app_matches("Spotify.exe", "spotify"));
        assert!(app_matches(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "spotify"
        ));
        assert!(app_matches("chrome.exe", "chrome.exe"));
        assert!(!app_matches("chrome.exe", "spotify"));
        assert!(!app_matches("chrome.exe", ""));
    }
}
