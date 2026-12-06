//! Where the playing video's picture goes when the user is not on its page.
//!
//! A video keeps playing while the user browses. These are the decisions about
//! its picture, kept apart from the drawing so they can be tested: which
//! surface shows it, what bringing it back from the pop-out window leads to,
//! and where the mini player sits.

use eframe::egui::{Rect, Vec2};

/// The user's choice for a playing video once they open another page. It is
/// stored on this device, like the other choices about this computer's
/// player, and is not synced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayPicture {
    /// A small picture floats over the page, inside the app.
    MiniPlayer,
    /// No picture: the video is heard, and Now playing controls it.
    SoundOnly,
    /// The picture moves to a window of its own.
    PopOut,
}

impl AwayPicture {
    pub const ALL: [AwayPicture; 3] =
        [AwayPicture::MiniPlayer, AwayPicture::SoundOnly, AwayPicture::PopOut];

    /// The stored value, or the mini player for anything else, including a
    /// value written by a newer version.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "sound" => AwayPicture::SoundOnly,
            "popout" => AwayPicture::PopOut,
            _ => AwayPicture::MiniPlayer,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            AwayPicture::MiniPlayer => "mini",
            AwayPicture::SoundOnly => "sound",
            AwayPicture::PopOut => "popout",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AwayPicture::MiniPlayer => "Mini player",
            AwayPicture::SoundOnly => "Sound only",
            AwayPicture::PopOut => "Pop-out window",
        }
    }
}

/// What the user did with the picture, beyond what the setting decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detached {
    /// The picture follows the page that is shown and the setting.
    #[default]
    Follow,
    /// The user popped it out: it stays in its window on every page,
    /// the video's own page included.
    PopOut,
    /// The user brought it back from the pop-out window while on another
    /// page: it stays in the app until they next leave a watch page, so a
    /// "Pop-out window" setting does not send it straight back out.
    InApp,
}

/// The surface that shows the playing video's picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    /// No picture to draw: nothing plays, or mpv's own window shows it.
    Nowhere,
    /// The big player of the video's page.
    WatchPage,
    /// The small picture over another page.
    MiniPlayer,
    /// The pop-out window.
    PopOut,
    /// The video is only heard.
    SoundOnly,
}

/// What the picture's place depends on.
#[derive(Clone, Copy, Debug)]
pub struct Situation {
    /// A video is the playing video, loading or not.
    pub playing: bool,
    /// The picture is not the app's to show: the "Separate MPV window" mode
    /// has a window of its own, and a cast device its screen.
    pub external: bool,
    /// The playing video's page is shown, or a card is flying to or from it.
    pub page_shown: bool,
    pub detached: Detached,
    pub away: AwayPicture,
}

/// Where the picture goes in a situation.
pub fn place(situation: Situation) -> Picture {
    if !situation.playing || situation.external {
        return Picture::Nowhere;
    }
    match situation.detached {
        Detached::PopOut => Picture::PopOut,
        _ if situation.page_shown => Picture::WatchPage,
        Detached::InApp => match situation.away {
            AwayPicture::SoundOnly => Picture::SoundOnly,
            AwayPicture::MiniPlayer | AwayPicture::PopOut => Picture::MiniPlayer,
        },
        Detached::Follow => match situation.away {
            AwayPicture::MiniPlayer => Picture::MiniPlayer,
            AwayPicture::SoundOnly => Picture::SoundOnly,
            AwayPicture::PopOut => Picture::PopOut,
        },
    }
}

/// What "Back to the app", or closing the pop-out window any way at all,
/// leaves: the big player when the video's page is shown, otherwise the
/// picture stays in the app as the setting says. It never stops playback.
pub fn bring_back(page_shown: bool) -> Detached {
    if page_shown {
        Detached::Follow
    } else {
        Detached::InApp
    }
}

/// Leaving a watch page ends a "keep it in the app" from earlier, so the
/// setting decides again. A popped-out picture stays popped out.
pub fn after_leaving_page(detached: Detached) -> Detached {
    match detached {
        Detached::InApp => Detached::Follow,
        other => other,
    }
}

/// The widest size chosen automatically, in points.
pub const MINI_WIDTH: f32 = 360.0;
const MINI_MAX_WIDTH: f32 = 640.0;
/// Its narrowest, unless the window itself is narrower.
const MINI_MIN_WIDTH: f32 = 200.0;
/// The space it keeps from the window's edges.
pub const MINI_MARGIN: f32 = 16.0;

/// Where the mini player sits in `window`. `offset` is how far its
/// bottom-right corner is from the window's, which keeps it in the corner the
/// user left it in when the window is resized. It is always wholly inside the
/// window and below `top_inset` (the top bar) when there is room for that.
pub fn mini_rect(window: Rect, top_inset: f32, offset: Vec2) -> Rect {
    mini_rect_with_width(window, top_inset, offset, (window.width() * 0.32).min(MINI_WIDTH))
}

/// Fit the requested width within the application window at 16:9.
pub fn mini_rect_with_width(window: Rect, top_inset: f32, offset: Vec2, wanted: f32) -> Rect {
    let margin = MINI_MARGIN.min(window.width() * 0.05).min(window.height() * 0.05);
    let top = if window.height() - top_inset >= MINI_MIN_WIDTH * 9.0 / 16.0 + 2.0 * margin {
        window.top() + top_inset
    } else {
        window.top()
    };
    let bounds = Rect::from_min_max(
        egui_pos(window.left() + margin, top + margin),
        egui_pos(window.right() - margin, window.bottom() - margin),
    );
    let width = wanted.clamp(MINI_MIN_WIDTH, MINI_MAX_WIDTH)
        .min(bounds.width().max(0.0))
        .min(bounds.height().max(0.0) * 16.0 / 9.0);
    let size = Vec2::new(width, width * 9.0 / 16.0);
    let right = (window.right() - offset.x).clamp(bounds.left() + size.x, bounds.right().max(bounds.left() + size.x));
    let bottom = (window.bottom() - offset.y).clamp(bounds.top() + size.y, bounds.bottom().max(bounds.top() + size.y));
    Rect::from_min_max(egui_pos(right - size.x, bottom - size.y), egui_pos(right, bottom))
}

/// The offset that puts the mini player at `rect`, for keeping a drag.
pub fn mini_offset(window: Rect, rect: Rect) -> Vec2 {
    window.max - rect.max
}

fn egui_pos(x: f32, y: f32) -> eframe::egui::Pos2 {
    eframe::egui::pos2(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_the_mini_keeps_the_anchor_and_aspect_ratio() {
        let screen = window(1100.0, 700.0);
        let offset = Vec2::splat(MINI_MARGIN);
        let small = mini_rect_with_width(screen, 56.0, offset, 240.0);
        let large = mini_rect_with_width(screen, 56.0, offset, 320.0);
        assert_eq!(small.max, large.max);
        assert_eq!(small.size(), Vec2::new(240.0, 135.0));
        assert_eq!(large.size(), Vec2::new(320.0, 180.0));
    }

    fn situation(page_shown: bool, detached: Detached, away: AwayPicture) -> Situation {
        Situation {
            playing: true,
            external: false,
            page_shown,
            detached,
            away,
        }
    }

    #[test]
    fn nothing_playing_puts_the_picture_nowhere() {
        for away in AwayPicture::ALL {
            for detached in [Detached::Follow, Detached::PopOut, Detached::InApp] {
                for page_shown in [false, true] {
                    let mut case = situation(page_shown, detached, away);
                    case.playing = false;
                    assert_eq!(place(case), Picture::Nowhere);
                }
            }
        }
    }

    #[test]
    fn the_separate_mpv_window_keeps_the_picture_whatever_the_setting() {
        for away in AwayPicture::ALL {
            for detached in [Detached::Follow, Detached::PopOut, Detached::InApp] {
                for page_shown in [false, true] {
                    let mut case = situation(page_shown, detached, away);
                    case.external = true;
                    assert_eq!(place(case), Picture::Nowhere);
                }
            }
        }
    }

    #[test]
    fn the_videos_page_shows_it_in_the_big_player_unless_popped_out() {
        for away in AwayPicture::ALL {
            assert_eq!(place(situation(true, Detached::Follow, away)), Picture::WatchPage);
            assert_eq!(place(situation(true, Detached::InApp, away)), Picture::WatchPage);
            assert_eq!(place(situation(true, Detached::PopOut, away)), Picture::PopOut);
        }
    }

    #[test]
    fn another_page_shows_the_picture_where_the_setting_says() {
        assert_eq!(place(situation(false, Detached::Follow, AwayPicture::MiniPlayer)), Picture::MiniPlayer);
        assert_eq!(place(situation(false, Detached::Follow, AwayPicture::SoundOnly)), Picture::SoundOnly);
        assert_eq!(place(situation(false, Detached::Follow, AwayPicture::PopOut)), Picture::PopOut);
    }

    #[test]
    fn a_popped_out_picture_stays_out_on_every_page() {
        for away in AwayPicture::ALL {
            for page_shown in [false, true] {
                assert_eq!(place(situation(page_shown, Detached::PopOut, away)), Picture::PopOut);
            }
        }
    }

    #[test]
    fn bringing_it_back_while_away_keeps_it_in_the_app() {
        assert_eq!(bring_back(false), Detached::InApp);
        assert_eq!(place(situation(false, bring_back(false), AwayPicture::MiniPlayer)), Picture::MiniPlayer);
        assert_eq!(place(situation(false, bring_back(false), AwayPicture::SoundOnly)), Picture::SoundOnly);
        // The pop-out setting must not send it straight back out.
        assert_eq!(place(situation(false, bring_back(false), AwayPicture::PopOut)), Picture::MiniPlayer);
    }

    #[test]
    fn bringing_it_back_on_the_videos_page_returns_it_to_the_big_player() {
        assert_eq!(bring_back(true), Detached::Follow);
        for away in AwayPicture::ALL {
            assert_eq!(place(situation(true, bring_back(true), away)), Picture::WatchPage);
        }
    }

    #[test]
    fn leaving_a_page_lets_the_setting_decide_again_but_keeps_a_pop_out() {
        assert_eq!(after_leaving_page(Detached::InApp), Detached::Follow);
        assert_eq!(after_leaving_page(Detached::Follow), Detached::Follow);
        assert_eq!(after_leaving_page(Detached::PopOut), Detached::PopOut);
        let left = after_leaving_page(bring_back(false));
        assert_eq!(place(situation(false, left, AwayPicture::PopOut)), Picture::PopOut);
    }

    #[test]
    fn the_away_setting_round_trips_and_falls_back_to_the_mini_player() {
        for choice in AwayPicture::ALL {
            assert_eq!(AwayPicture::from_setting(choice.setting()), choice);
        }
        assert_eq!(AwayPicture::from_setting(""), AwayPicture::MiniPlayer);
        assert_eq!(AwayPicture::from_setting("hologram"), AwayPicture::MiniPlayer);
    }

    fn window(width: f32, height: f32) -> Rect {
        Rect::from_min_size(egui_pos(0.0, 0.0), Vec2::new(width, height))
    }

    #[test]
    fn the_mini_player_starts_in_the_bottom_right_corner_at_its_full_width() {
        let screen = window(1400.0, 900.0);
        let rect = mini_rect(screen, 56.0, Vec2::splat(MINI_MARGIN));
        assert_eq!(rect.width(), MINI_WIDTH);
        assert!((rect.height() - MINI_WIDTH * 9.0 / 16.0).abs() < 0.01);
        assert_eq!(rect.right_bottom(), egui_pos(1400.0 - MINI_MARGIN, 900.0 - MINI_MARGIN));
    }

    #[test]
    fn the_mini_player_is_smaller_in_a_narrow_window() {
        let rect = mini_rect(window(700.0, 600.0), 56.0, Vec2::splat(MINI_MARGIN));
        assert!(rect.width() < MINI_WIDTH);
        assert!(rect.width() >= MINI_MIN_WIDTH);
    }

    #[test]
    fn the_mini_player_stays_inside_the_window_for_any_size_and_drag() {
        let widths = [120.0, 240.0, 480.0, 800.0, 1280.0, 2560.0];
        let heights = [90.0, 200.0, 400.0, 720.0, 1440.0];
        let offsets = [-5000.0, -300.0, -1.0, 0.0, 16.0, 250.0, 900.0, 5000.0];
        for width in widths {
            for height in heights {
                let screen = window(width, height);
                for dx in offsets {
                    for dy in offsets {
                        let rect = mini_rect(screen, 56.0, Vec2::new(dx, dy));
                        assert!(
                            screen.contains_rect(rect),
                            "{rect:?} leaves {screen:?} at offset {dx},{dy}"
                        );
                        assert!(rect.width() > 0.0 && rect.height() > 0.0);
                        assert!((rect.width() / rect.height() - 16.0 / 9.0).abs() < 0.01);
                    }
                }
            }
        }
    }

    #[test]
    fn a_dragged_mini_player_keeps_its_place() {
        let screen = window(1200.0, 800.0);
        let start = mini_rect(screen, 56.0, Vec2::splat(MINI_MARGIN));
        let moved = start.translate(Vec2::new(-400.0, -200.0));
        let offset = mini_offset(screen, moved);
        assert_eq!(mini_rect(screen, 56.0, offset), moved);
    }

    #[test]
    fn the_mini_player_stays_below_the_top_bar_when_dragged_up() {
        let screen = window(1200.0, 800.0);
        let rect = mini_rect(screen, 56.0, Vec2::new(16.0, 5000.0));
        assert!(rect.top() >= 56.0);
    }
}
