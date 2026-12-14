use super::*;
use crate::application::management::live::Frame;
use crate::domain::resolver::fielding_physics::estimate_ball_state_at_time;
use crate::domain::shared::{
    ball::{BattedBall, ReplayTravel},
    game::BattingResult as B,
};

fn sound(result: B, swung: Option<bool>) -> &'static str {
    match result {
        B::StrikeSwung => "swing",
        B::Strikeout if swung == Some(true) => "swing",
        B::Strikeout | B::Take | B::Walk | B::HitByPitch | B::WildPitch => "take",
        B::BalkInterruptedDelivery | B::BalkNoStop => "",
        _ => "contact",
    }
}

// The estimator uses the recorded fence and bounce anchors. Always include those
// times and the actual fielding instant, even between regular samples.
fn motion(ball: &BattedBall, fielded: Option<f64>) -> Vec<[f64; 5]> {
    let end = fielded
        .filter(|&t| t >= 0.0 && t < ball.total_time)
        .unwrap_or(ball.total_time);
    if ball.launch_speed <= 0.0 || !end.is_finite() || end <= 0.0 {
        return vec![];
    }
    let ground = matches!(
        ball.replay_path(fielded).first().map(|s| s.travel),
        Some(ReplayTravel::Ground)
    );
    let mut times: Vec<_> = (0..=60).map(|i| end * i as f64 / 60.).collect();
    times.extend(
        [ball.first_bounce_time, ball.fence_impact_time]
            .into_iter()
            .flatten()
            .filter(|&t| t > 0.0 && t < end),
    );
    times.sort_by(f64::total_cmp);
    times.dedup();
    times
        .into_iter()
        .map(|t| {
            let (_, _, x, y, h, _) = estimate_ball_state_at_time(t, ball);
            let rolling = ground || ball.first_bounce_time.is_some_and(|b| t >= b);
            [
                t,
                x,
                y,
                if rolling { 0. } else { h },
                if rolling { 1. } else { 0. },
            ]
        })
        .collect()
}

pub(super) fn overlay(frame: &Frame, c: &GameCursor, runners: [bool; 3], latest: bool) -> Element {
    let Some(b) = c.current_batting_view() else {
        return rsx! {};
    };
    let credit = frame
        .stats
        .plays
        .get(&u32::from(c.count_seq))
        .and_then(|p| p.appearance.as_ref());
    let swung = credit.and_then(|a| a.swung);
    let cue = if latest { sound(b.result, swung) } else { "" };
    let play = format!("{}-{}", frame.game.id, c.count_seq);
    if !b.result.completes_plate_appearance() {
        // Keep pitch audio independent of the plate appearance banner.
        return rsx! { span { hidden: true, "data-play":play, "data-cue":cue } };
    }
    let rbi = credit.is_some_and(|a| a.rbi > 0);
    let hit = matches!(b.result, B::Single | B::Double | B::Triple | B::HomeRun);
    let pitch = c.current_pitching_view().ok();
    let title = match b.result {
        B::Single if b.fielder_position.is_some() => bilingual(
            format!("{}安打", b.fielder_position.unwrap()),
            batting_box::result_text(b, false, None),
        ),
        _ => batting_box::result_text(b, credit.is_some_and(|a| a.sacrifice_fly), swung),
    };
    let bases = match runners {
        [false, false, false] => bilingual("ランナーなし".into(), "Bases empty".into()),
        [true, true, true] => bilingual("満塁".into(), "Bases loaded".into()),
        _ => {
            let nums = runners
                .into_iter()
                .enumerate()
                .filter(|(_, on)| *on)
                .map(|(i, _)| (i + 1).to_string())
                .collect::<Vec<_>>();
            bilingual(
                format!("ランナー{}塁", nums.join("・")),
                format!("On {}", nums.join(", ")),
            )
        }
    };
    let detail = pitch.map_or_else(
        || bases.clone(),
        |p| {
            bilingual(
                format!("{}、{bases}", p.ball.pitch_type),
                format!("{} · {bases}", p.ball.pitch_type),
            )
        },
    );
    let samples = if !latest {
        Vec::new()
    } else {
        motion(&b.ball, b.time_to_field)
    };
    let data = serde_json::to_string(&samples).unwrap_or_default();
    rsx! {
        div { class:if hit {"live-result live-hit"} else {"live-result"},
            "data-play":play,
            "data-cue":cue,
            "data-rbi":if rbi {"yes"} else {"no"},
            "data-motion":data,
            strong {"{title}"} span {"{detail}"}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::util::PolarPosition;
    #[test]
    fn samples_end_at_fielding_and_shadow_meets_the_bounce() {
        let mut ball = BattedBall::default();
        assert!(motion(&ball, None).is_empty());
        ball.launch_speed = 38.;
        ball.launch_angle = 31.;
        ball.max_height = 15.;
        ball.total_time = 5.;
        ball.first_bounce_time = Some(2.37);
        ball.first_bounce_position = Some(PolarPosition::new(70., 0.));
        ball.final_position = PolarPosition::new(95., 0.);
        let samples = motion(&ball, Some(3.));
        assert!(samples.iter().any(|p| p[3] > 10.));
        assert!(samples.contains(&[2.37, 0., 70., 0., 1.]));
        assert_eq!(samples.last().unwrap()[0], 3.);
    }
    #[test]
    fn separates_swinging_and_called_strikes() {
        assert_eq!(sound(B::Strikeout, Some(true)), "swing");
        assert_eq!(sound(B::Strikeout, Some(false)), "take");
        assert_eq!(sound(B::Foul, None), "contact");
    }
}
