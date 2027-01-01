use crate::domain::shared::ball::{ReplaySegment, ReplayTravel};
use crate::domain::shared::game::BASE_DISTANCE;
use crate::domain::shared::game_state::{GameError, WindCondition};
use crate::domain::shared::player::Position;
use crate::domain::util::PolarPosition;
use crate::proj_dirs;
use crate::t;
use kurbo::{Affine, BezPath, CubicBez, Line, PathEl, Point, Shape, Vec2};
use serde::{Deserialize, Serialize};
use std::f64::consts::SQRT_2;
use strum_macros::{AsRefStr, EnumString};
use svg::Document;
use svg::node::element::path::Data;
use svg::node::element::{Circle, ClipPath, Line as svgLine, Path, Rectangle, Text};
use validator::Validate;

/// Polar distance (centimetres) and angle (hundredths of a degree), in scorebook order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldingPositions([[i32; 2]; 9]);

impl Default for FieldingPositions {
    fn default() -> Self {
        Self([
            [(MOUND_DISTANCE * 100.0) as i32, 0],
            [0, 0],
            [3500, 3300],
            [4000, 1800],
            [3500, -3300],
            [4000, -1800],
            [8000, -2600],
            [9000, 0],
            [8000, 2600],
        ])
    }
}

impl FieldingPositions {
    const ROLES: [Position; 9] = [
        Position::P,
        Position::C,
        Position::FB,
        Position::SB,
        Position::TB,
        Position::SS,
        Position::LF,
        Position::CF,
        Position::RF,
    ];

    pub fn get(&self, role: Position) -> Option<PolarPosition> {
        let index = Self::ROLES.iter().position(|&p| p == role)?;
        let [distance, angle] = self.0[index];
        Some(PolarPosition::new(
            f64::from(distance) / 100.0,
            f64::from(angle) / 100.0,
        ))
    }

    pub fn set(&mut self, role: Position, point: PolarPosition) {
        if let Some(i) = Self::ROLES.iter().position(|&p| p == role) {
            self.0[i] = [
                (point.distance * 100.0).round() as i32,
                (point.angle * 100.0).round() as i32,
            ];
        }
    }
}

pub const MOUND_DISTANCE: f64 = 18.44;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, EnumString, AsRefStr)]
pub enum Base {
    Home,
    First,
    Second,
    Third,
}
impl Base {
    pub fn polar_position(&self) -> PolarPosition {
        let second_base_distance = BASE_DISTANCE * SQRT_2;
        match self.clone() {
            Base::Home => PolarPosition::new(0.0, 0.0),
            Base::First => PolarPosition::new(BASE_DISTANCE, 45.0),
            Base::Second => PolarPosition::new(second_base_distance, 0.0),
            Base::Third => PolarPosition::new(BASE_DISTANCE, -45.0),
        }
    }
}
impl std::fmt::Display for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Base::Home => write!(f, "{}", t!("home")),
            Base::First => write!(f, "{}", t!("first")),
            Base::Second => write!(f, "{}", t!("second")),
            Base::Third => write!(f, "{}", t!("third")),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct Stadium {
    pub id: u16,
    pub name: String,
    pub foul_pole_distance: f64,
    pub center_fence_distance: f64,
    #[serde(default)]
    pub is_dome: bool,
    pub(crate) fence_line: kurbo::BezPath,
    pub(crate) fence_height: f64,
}

/// Vertical coordinates of the two Bézier controls on one side of the outfield.
#[derive(Clone, Copy)]
struct Gap {
    shoulder: f64,
    center: f64,
}

impl Gap {
    fn legacy(depth: f64, offset: f64) -> Self {
        Self {
            shoulder: 0.86 * depth + offset,
            center: 1.01 * depth + offset,
        }
    }
}

impl Stadium {
    pub fn new(
        id: u16,
        name: String,
        foul_pole_distance: f64,
        center_fence_distance: f64,
        fence_height: f64,
    ) -> Self {
        let fence_line = Self::build_fence_line(foul_pole_distance, center_fence_distance);

        Self {
            id,
            name,
            foul_pole_distance,
            center_fence_distance,
            fence_line,
            is_dome: false,
            fence_height,
        }
    }

    pub(crate) fn home_park(name: &str, index: usize) -> Self {
        // Each block of three clubs includes one dome. The size and gap
        // rotations are independent so adjacent clubs get different parks.
        let is_dome = index % 3 == 0;
        let suffix = if is_dome { "ドーム" } else { "球場" };
        let (poles, center, height) = [
            (100., 122., 4.0),
            (96., 118., 2.5),
            (101., 124., 3.0),
            (98., 120., 4.5),
            (99., 122., 2.0),
            (100., 120., 3.5),
        ][index % 6];
        // Mirror the shoulders. A horizontal tangent at center avoids a dip
        // or a pointed join even when the alleys are shallow.
        let gap = Gap {
            shoulder: 0.86 * center + [0., -8., -2., -5.][index % 4],
            center,
        };
        Self {
            id: 0, // Assigned by SQLite.
            name: format!("{name}{suffix}"),
            is_dome,
            foul_pole_distance: poles,
            center_fence_distance: center,
            fence_height: height,
            fence_line: Self::fence_with_gaps(poles, center, gap, gap, true),
        }
    }

    pub fn fence_line_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&self.fence_line)
    }

    /// Use the reference's horizontal boundary for a controlled comparison.
    /// The venue identity and roof-dependent wind remain those of this park.
    pub fn with_fence_from(&self, reference: &Self, match_height: bool) -> Self {
        Self {
            foul_pole_distance: reference.foul_pole_distance,
            center_fence_distance: reference.center_fence_distance,
            fence_line: reference.fence_line.clone(),
            fence_height: if match_height {
                reference.fence_height
            } else {
                self.fence_height
            },
            ..self.clone()
        }
    }

    /// Use another park's fence height with this park's horizontal boundary.
    pub fn with_fence_height_from(&self, reference: &Self) -> Self {
        Self {
            fence_height: reference.fence_height,
            ..self.clone()
        }
    }

    pub fn build_fence_line_json(
        foul_pole_distance: f64,
        center_fence_distance: f64,
    ) -> Result<String, serde_json::Error> {
        serde_json::to_string(&Self::build_fence_line(
            foul_pole_distance,
            center_fence_distance,
        ))
    }

    fn build_fence_line(foul_pole_distance: f64, center_fence_distance: f64) -> BezPath {
        let gap = Gap::legacy(center_fence_distance, 0.);
        Self::fence_with_gaps(foul_pole_distance, center_fence_distance, gap, gap, false)
    }

    /// Reproduce the previous generated path for exact migration checks only.
    pub(crate) fn legacy_home_fence_json(index: usize) -> Result<String, serde_json::Error> {
        let park = Self::home_park("", index);
        let center = park.center_fence_distance;
        let (left, right) = [(0., 0.), (-6., 5.), (5., 5.), (5., -6.)][index % 4];
        serde_json::to_string(&Self::fence_with_gaps(
            park.foul_pole_distance,
            center,
            Gap::legacy(center, left),
            Gap::legacy(center, right),
            true,
        ))
    }

    // Move the control points on each side independently while keeping center
    // and both poles fixed. Legacy parks retain the original foul corner.
    fn fence_with_gaps(
        foul_pole_distance: f64,
        center_fence_distance: f64,
        left: Gap,
        right: Gap,
        anchor_poles: bool,
    ) -> BezPath {
        let homerun_pole_x = foul_pole_distance / SQRT_2;
        let homerun_pole_y = foul_pole_distance / SQRT_2;
        let center_fence_x = 0.0;
        let center_fence_y = center_fence_distance;
        let foul_fence_y = if anchor_poles {
            homerun_pole_y
        } else {
            homerun_pole_y - foul_pole_distance * 0.065
        };

        let backnet_x = 0.14 * center_fence_distance;
        let backnet_y = -0.09 * center_fence_distance;
        let infield_x = 0.41 * center_fence_distance;
        let infield_y = 0.32 * center_fence_distance;
        let outfield_x1 = 0.534 * center_fence_distance;
        let outfield_x2 = 0.3 * center_fence_distance;

        let mut fence_line = BezPath::new();
        fence_line.move_to(Point::new(0.0, -10.0));
        fence_line.curve_to(
            Point::new(backnet_x, backnet_y),
            Point::new(infield_x, infield_y),
            Point::new(homerun_pole_x, foul_fence_y),
        );
        fence_line.curve_to(
            Point::new(outfield_x1, right.shoulder),
            Point::new(outfield_x2, right.center),
            Point::new(center_fence_x, center_fence_y),
        );
        fence_line.curve_to(
            Point::new(-outfield_x2, left.center),
            Point::new(-outfield_x1, left.shoulder),
            Point::new(-homerun_pole_x, foul_fence_y),
        );
        fence_line.curve_to(
            Point::new(-infield_x, infield_y),
            Point::new(-backnet_x, backnet_y),
            Point::new(0.0, -10.0),
        );
        fence_line.close_path();

        fence_line
    }

    pub fn draw_fence(&self) {
        let scale = 4.0; // 1m = 4px
        let svg_width = 800.0;
        let svg_height = 800.0;

        let home_x = svg_width / 2.0; // 400.0
        let home_y = svg_height - 50.0; // 750.0

        let to_svg =
            Affine::translate(Vec2::new(home_x, home_y)) * Affine::scale_non_uniform(scale, -scale);
        let fence_line_svg_path = to_svg * &self.fence_line;

        let fence_path = Path::new()
            .set("stroke", "white") // White line
            .set("stroke-width", 2)
            .set("fill", "#2e8b57")
            .set("d", fence_line_svg_path.to_svg());

        let fence_svg = Document::new()
            .set("viewBox", (0, 0, svg_width, svg_height))
            .set("width", svg_width)
            .set("height", svg_height)
            .add(fence_path);

        draw(fence_svg);
    }

    /// Draw the playing surface and highlight each occupied base in first-to-third order.
    pub fn replay_svg(&self, occupied: [bool; 3]) -> Document {
        self.replay_fielders_svg(occupied, FieldingPositions::default())
    }

    pub fn replay_fielders_svg(
        &self,
        occupied: [bool; 3],
        positions: FieldingPositions,
    ) -> Document {
        self.replay_play_svg(occupied, positions, &[])
    }

    pub fn replay_play_svg(
        &self,
        occupied: [bool; 3],
        positions: FieldingPositions,
        ball_path: &[ReplaySegment],
    ) -> Document {
        field_svg(self, Some(occupied), positions, ball_path)
    }

    pub fn fence_distance_at_angle(&self, angle: f64) -> Result<f64, GameError> {
        if let Some(distance) = self
            .fence_intersection_at_angle(angle)
            .map(|intersect_pt| intersect_pt.distance(Point::ORIGIN))
        {
            Ok(distance)
        } else {
            return Err(GameError::StadiumHasNoFenceIntersection);
        }
    }

    fn fence_intersection_at_angle(&self, angle: f64) -> Option<Point> {
        let ray_distance = self.center_fence_distance.max(self.foul_pole_distance) * 2.0;
        let ray_end_position = PolarPosition::new(ray_distance, angle);
        let ray = Line::new(
            Point::ORIGIN,
            Point {
                x: ray_end_position.x,
                y: ray_end_position.y,
            },
        );

        find_intersections(&self.fence_line, ray)
    }

    // TODO: Add more wind conditions.
    pub fn default_wind(&self) -> WindCondition {
        WindCondition {
            speed_m_per_s: if self.is_dome { 0.0 } else { 2.0 },
            dir_deg: 315.0,
        }
    }
}

impl Default for Stadium {
    fn default() -> Self {
        Self::new(1, "Stadium A".to_string(), 98.0, 120.0, 2.0)
    }
}

pub fn draw(document: Document) {
    let svg_path = proj_dirs().data_dir().join("stadium.svg");
    svg::save(svg_path, &document).unwrap();
}

pub fn generate_svg() -> Document {
    field_svg(&Stadium::default(), None, FieldingPositions::default(), &[])
}

fn field_svg(
    stadium: &Stadium,
    replay_occupancy: Option<[bool; 3]>,
    positions: FieldingPositions,
    ball_path: &[ReplaySegment],
) -> Document {
    const FENCE_STROKE_WIDTH: f64 = 7.0;
    let occupied = replay_occupancy.unwrap_or_default();
    let width: f64 = 900.0;
    let height: f64 = 820.0;
    let home_x = width / 2.0;
    let home_y = height - 140.0;
    let bounds = stadium.fence_line.bounding_box();
    let scale = 5.0_f64
        .min((home_x - 20.0) / bounds.x1.abs().max(bounds.x0.abs()))
        .min((home_y - 20.0) / bounds.y1)
        .min((height - home_y - 20.0) / bounds.y0.abs());
    let to_svg =
        Affine::translate(Vec2::new(home_x, home_y)) * Affine::scale_non_uniform(scale, -scale);
    let fence_path = to_svg * &stadium.fence_line;
    let fence = fence_path.to_svg();
    let (x, y, svg_width, svg_height) = if replay_occupancy.is_some() {
        // Allow half the fence stroke and half a unit for anti-aliasing.
        let padding = (FENCE_STROKE_WIDTH + 1.0) / 2.0;
        let bounds = fence_path.bounding_box();
        (
            bounds.x0 - padding,
            bounds.y0 - padding,
            bounds.width() + padding * 2.0,
            bounds.height() + padding * 2.0,
        )
    } else {
        (0.0, 0.0, width, height)
    };

    let mut document = Document::new()
        .set("width", svg_width)
        .set("height", svg_height)
        .set("viewBox", (x, y, svg_width, svg_height));

    let px = |value: f64| value * scale;

    let base_dist = BASE_DISTANCE * scale;
    let offset = base_dist / SQRT_2;

    let p1b_x = home_x + offset;
    let p1b_y = home_y - offset;
    let p2b_x = home_x;
    let p2b_y = home_y - base_dist * SQRT_2;
    let p3b_x = home_x - offset;
    let p3b_y = home_y - offset;

    if replay_occupancy.is_none() {
        document = document.add(
            Rectangle::new()
                .set("width", width)
                .set("height", height)
                .set("fill", "#555555"),
        );
    }

    // Use the same fence path as the simulation. Clip the fair territory to it
    // so the foul lines and outfield grass follow the recorded park geometry.
    let fair_territory = Data::new()
        .move_to((home_x, home_y))
        .line_to((home_x - home_y, 0))
        .line_to((home_x + home_y, 0))
        .close();
    document = document
        .add(
            ClipPath::new()
                .set("id", "stadium-boundary")
                .add(Path::new().set("d", fence.clone())),
        )
        .add(Path::new().set("d", fence.clone()).set("fill", "#666666"))
        .add(
            Path::new()
                .set("d", fair_territory)
                .set("clip-path", "url(#stadium-boundary)")
                .set("fill", "#2e8b57"),
        );

    // Infield dirt
    let infield_line_offset = px(10.0);
    let infield_right_x = p1b_x + infield_line_offset;
    let infield_edge_y = p1b_y - infield_line_offset;
    let infield_left_x = p3b_x - infield_line_offset;
    let infield_data = Data::new()
        .move_to((home_x, home_y))
        .line_to((infield_right_x, infield_edge_y))
        .elliptical_arc_to((px(31.0), px(31.0), 0, 0, 0, infield_left_x, infield_edge_y))
        .line_to((home_x, home_y))
        .close();

    document = document.add(
        Path::new()
            .set("d", infield_data)
            .set("fill", "#c9a56f")
            .set("stroke", "none"),
    );

    document = document.add(
        Path::new()
            .set("id", "fence")
            .set("d", fence)
            .set("fill", "none")
            .set("stroke", "#f8f8f8")
            .set("stroke-width", FENCE_STROKE_WIDTH)
            .set("stroke-linejoin", "round"),
    );

    for angle in [-45.0, 45.0] {
        if let Some(intersection) = stadium.fence_intersection_at_angle(angle) {
            let pole = to_svg * intersection;
            document = document.add(
                svgLine::new()
                    .set("x1", home_x)
                    .set("y1", home_y)
                    .set("x2", pole.x)
                    .set("y2", pole.y)
                    .set("stroke", "#fff")
                    .set("stroke-width", 5),
            );
        }
    }
    document = document.add(
        svgLine::new()
            .set("x1", p1b_x)
            .set("y1", p1b_y)
            .set("x2", p2b_x - px(0.25))
            .set("y2", p2b_y - px(0.25))
            .set("stroke", "#fff")
            .set("stroke-width", 5),
    );
    document = document.add(
        svgLine::new()
            .set("x1", p2b_x + px(0.25))
            .set("y1", p2b_y - px(0.25))
            .set("x2", p3b_x)
            .set("y2", p3b_y)
            .set("stroke", "#fff")
            .set("stroke-width", 5),
    );

    let mound_y = home_y - px(MOUND_DISTANCE);
    document = document
        .add(
            Circle::new()
                .set("cx", home_x)
                .set("cy", mound_y)
                .set("r", px(2.75))
                .set("fill", "#c9a56f"),
        )
        .add(
            Rectangle::new()
                .set("x", home_x - px(0.6))
                .set("y", mound_y - px(0.2))
                .set("width", px(1.2))
                .set("height", px(0.4))
                .set("fill", "#fff"),
        );

    // Bases
    let base_length = px(4.0);
    let p1b_path = Data::new()
        .move_to((p1b_x, p1b_y))
        .line_to((p1b_x - base_length / 2.0, p1b_y - base_length / 2.0))
        .line_to((p1b_x - base_length, p1b_y))
        .line_to((p1b_x - base_length / 2.0, p1b_y + base_length / 2.0))
        .line_to((p1b_x, p1b_y))
        .close();

    document = document.add(
        Path::new()
            .set("id", "base-1")
            .set("d", p1b_path)
            .set("fill", if occupied[0] { "#ffe36c" } else { "white" })
            .set("stroke", "none"),
    );

    let p2b_path = Data::new()
        .move_to((p2b_x, p2b_y))
        .line_to((p2b_x - base_length / 2.0, p2b_y + base_length / 2.0))
        .line_to((p2b_x, p2b_y + base_length))
        .line_to((p2b_x + base_length / 2.0, p2b_y + base_length / 2.0))
        .line_to((p2b_x, p2b_y))
        .close();

    document = document.add(
        Path::new()
            .set("id", "base-2")
            .set("d", p2b_path)
            .set("fill", if occupied[1] { "#ffe36c" } else { "white" })
            .set("stroke", "none"),
    );

    let p3b_path = Data::new()
        .move_to((p3b_x, p3b_y))
        .line_to((p3b_x + base_length / 2.0, p3b_y - base_length / 2.0))
        .line_to((p3b_x + base_length, p3b_y))
        .line_to((p3b_x + base_length / 2.0, p3b_y + base_length / 2.0))
        .line_to((p3b_x, p3b_y))
        .close();

    document = document.add(
        Path::new()
            .set("id", "base-3")
            .set("d", p3b_path)
            .set("fill", if occupied[2] { "#ffe36c" } else { "white" })
            .set("stroke", "none"),
    );

    let home_base_length = px(3.5);
    let phb_path = Data::new()
        .move_to((home_x, home_y - px(0.5)))
        .line_to((home_x - home_base_length / 2.0, home_y - base_length / 2.0))
        .line_to((home_x - home_base_length / 2.0, home_y - base_length))
        .line_to((home_x + home_base_length / 2.0, home_y - base_length))
        .line_to((home_x + home_base_length / 2.0, home_y - base_length / 2.0))
        .line_to((home_x, home_y - px(0.5)))
        .close();

    document = document.add(
        Path::new()
            .set("d", phb_path)
            .set("fill", "white")
            .set("stroke", "none"),
    );

    if !ball_path.is_empty() {
        let mut track = svg::node::element::Group::new()
            .set("id", "batted-ball-path")
            .set("data-scale",scale).set("data-x",home_x).set("data-y",home_y)
            .set("clip-path", "url(#stadium-boundary)");
        let (mut x, mut y) = (home_x, home_y);
        for segment in ball_path {
            let (ex, ey) = polar_to_svg(home_x, home_y, &segment.to, scale);
            let start = Data::new().move_to((x, y));
            let line = match segment.travel {
                ReplayTravel::Fly { launch_angle } => {
                    // Offset the control point normal to the ground track so a
                    // straightaway fly also has a visible arc in plan view.
                    let (dx, dy) = (ex - x, ey - y);
                    let bend = 0.22 * launch_angle.clamp(0.0, 90.0).to_radians().sin();
                    let side = if dx < 0.0 { -1.0 } else { 1.0 };
                    let cx = (x + ex) * 0.5 + side * dy * bend;
                    let cy = (y + ey) * 0.5 - side * dx * bend;
                    start.quadratic_curve_to((cx, cy, ex, ey))
                }
                _ => start.line_to((ex, ey)),
            };
            let mut path = Path::new().set("d", line).set("fill", "none");
            if segment.travel == ReplayTravel::Ground {
                path = path.set("stroke-dasharray", "12 8");
            }
            track = track
                .add(path.clone().set("stroke", "white").set("stroke-width", 7))
                .add(path.set("stroke", "#c54b18").set("stroke-width", 4));
            (x, y) = (ex, ey);
        }
        document = document.add(
            track.add(
                Circle::new()
                    .set("cx", x)
                    .set("cy", y)
                    .set("r", 7)
                    .set("fill", "#c54b18")
                    .set("stroke", "white")
                    .set("stroke-width", 2),
            ),
        );
    }

    let replay = replay_occupancy.is_some();
    let mut labels = Vec::<(f64, f64)>::new();
    for (role, name) in FieldingPositions::ROLES
        .into_iter()
        .zip(["P", "C", "1B", "2B", "3B", "SS", "LF", "CF", "RF"])
    {
        let pos = positions.get(role).expect("fielding role");
        let (x, y) = polar_to_svg(home_x, home_y, &pos, scale);
        document = document.add(
            Circle::new()
                .set("data-position", name)
                .set("cx", x)
                .set("cy", y)
                .set("r", if replay { 5 } else { 4 })
                .set("fill", if replay { "#264c85" } else { "#ff4444" })
                .set("stroke", "white")
                .set("stroke-width", if replay { 2 } else { 1 }),
        );
        let mut label_y = y + 4.0;
        if replay {
            while labels
                .iter()
                .any(|&(lx, ly)| (x - lx).abs() < 25.0 && (label_y - ly).abs() < 18.0)
            {
                label_y -= 19.0;
            }
            labels.push((x, label_y));
        }
        let mut label = Text::new(name)
            .set("x", x + 11.0)
            .set("y", label_y)
            .set("fill", "white")
            .set("font-size", if replay { 18 } else { 12 })
            .set("font-weight", "bold");
        if replay {
            label = label
                .set("paint-order", "stroke")
                .set("stroke", "#23433b")
                .set("stroke-width", 3);
        }
        document = document.add(label);
    }

    document
}

fn polar_to_svg(home_x: f64, home_y: f64, pos: &PolarPosition, scale: f64) -> (f64, f64) {
    let rad = (pos.angle as f64).to_radians();
    let dist_px = pos.distance as f64 * scale;
    // 0° points upward (negative y), positive angles go clockwise
    let x = home_x + dist_px * rad.sin();
    let y = home_y - dist_px * rad.cos();
    (x, y)
}

// Helper function to mathematically calculate the intersection of two line segments
fn line_intersection(line1: Line, line2: Line) -> Option<Point> {
    let p0 = line1.p0;
    let p1 = line1.p1;
    let q0 = line2.p0;
    let q1 = line2.p1;

    // Use cross product to determine the intersection
    let s1_x = p1.x - p0.x;
    let s1_y = p1.y - p0.y;
    let s2_x = q1.x - q0.x;
    let s2_y = q1.y - q0.y;

    let denom = s1_x * s2_y - s2_x * s1_y;
    if denom.abs() < 1e-9 {
        return None; // Parallel or overlapping — no intersection
    }

    let s = (-s1_y * (p0.x - q0.x) + s1_x * (p0.y - q0.y)) / denom;
    let t = (s2_x * (p0.y - q0.y) - s2_y * (p0.x - q0.x)) / denom;

    // At a foul pole, rounding can put the hit just outside both adjoining
    // segments. Allow endpoint roundoff and snap back onto the fence.
    let segment = -1e-12..=1.0 + 1e-12;
    if segment.contains(&s) && segment.contains(&t) {
        let t = t.clamp(0.0, 1.0);
        Some(Point::new(p0.x + (t * s1_x), p0.y + (t * s1_y)))
    } else {
        None // Lines intersect as infinite lines, but outside the finite segment range
    }
}

// Return the first intersection found between a BezPath and a Line
// All elements are curves, so PathEl::LineTo(p) cases are not handled.
fn find_intersections(path: &BezPath, ray: Line) -> Option<Point> {
    let mut last_point = Point::ORIGIN;

    // Iterate over each element in the path (checking whether it's a line or Bezier curve)
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                last_point = p;
            }
            PathEl::CurveTo(p1, p2, p) => {
                let cubic = CubicBez::new(last_point, p1, p2, p);
                let mut flattened = Vec::new();
                kurbo::flatten(cubic.path_elements(0.1), 0.1, |flattened_el| {
                    flattened.push(flattened_el);
                });

                let mut segment_last = last_point;

                for flattened_el in flattened {
                    match flattened_el {
                        PathEl::MoveTo(pt) => {
                            segment_last = pt;
                        }
                        PathEl::LineTo(pt) => {
                            let sub_line = Line::new(segment_last, pt);
                            if let Some(intersect_pt) = line_intersection(sub_line, ray) {
                                return Some(intersect_pt);
                            }
                            segment_last = pt;
                        }
                        _ => {}
                    }
                }
                last_point = p;
            }
            _ => {}
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_point_approx_eq(actual: Point, expected: Point) {
        let epsilon = 1e-9;
        assert!(
            (actual.x - expected.x).abs() < epsilon && (actual.y - expected.y).abs() < epsilon,
            "actual point {actual:?} did not approximately equal expected point {expected:?}"
        );
    }

    fn assert_f64_approx_eq(actual: f64, expected: f64) {
        let epsilon = 1e-6;
        assert!(
            (actual - expected).abs() < epsilon,
            "actual value {actual} did not approximately equal expected value {expected}"
        );
    }

    fn assert_path_approx_eq(actual: &BezPath, expected: &BezPath) {
        let actual_elements = actual.elements();
        let expected_elements = expected.elements();
        assert_eq!(actual_elements.len(), expected_elements.len());

        for (actual, expected) in actual_elements.iter().zip(expected_elements.iter()) {
            match (actual, expected) {
                (PathEl::MoveTo(actual), PathEl::MoveTo(expected))
                | (PathEl::LineTo(actual), PathEl::LineTo(expected)) => {
                    assert_point_approx_eq(*actual, *expected);
                }
                (
                    PathEl::CurveTo(actual_p1, actual_p2, actual_p),
                    PathEl::CurveTo(expected_p1, expected_p2, expected_p),
                ) => {
                    assert_point_approx_eq(*actual_p1, *expected_p1);
                    assert_point_approx_eq(*actual_p2, *expected_p2);
                    assert_point_approx_eq(*actual_p, *expected_p);
                }
                (PathEl::QuadTo(actual_p1, actual_p), PathEl::QuadTo(expected_p1, expected_p)) => {
                    assert_point_approx_eq(*actual_p1, *expected_p1);
                    assert_point_approx_eq(*actual_p, *expected_p);
                }
                (PathEl::ClosePath, PathEl::ClosePath) => {}
                _ => panic!("actual path element {actual:?} did not match expected {expected:?}"),
            }
        }
    }

    #[test]
    fn replay_svg_uses_its_stadium_and_highlights_the_occupied_bases() {
        let stadium = Stadium::new(2, "Replay Park".into(), 104.0, 126.0, 3.0);
        let svg = stadium.replay_svg([true, false, true]).to_string();
        let element = |id| {
            let attribute = format!(r#"id="{id}""#);
            svg.split('<')
                .find(|element| element.contains(&attribute))
                .unwrap()
        };
        let view_box = svg
            .split_once(r#"viewBox=""#)
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let bounds: Vec<f64> = view_box
            .split_ascii_whitespace()
            .map(|value| value.parse().unwrap())
            .collect();
        assert!(bounds[0] > 0.0 && bounds[1] > 0.0);
        assert!(bounds[2] < 900.0 && bounds[3] < 820.0);
        assert!(!svg.contains("#555555"));
        assert!(generate_svg().to_string().contains("#555555"));
        assert!(element("fence").starts_with("path "));
        let default_svg = Stadium::default()
            .replay_svg([true, false, true])
            .to_string();
        assert!(!default_svg.contains(element("fence")));
        assert!(element("base-1").contains(r##"fill="#ffe36c""##));
        assert!(element("base-2").contains(r#"fill="white""#));
        assert!(element("base-3").contains(r##"fill="#ffe36c""##));
    }

    #[test]
    fn replay_moves_only_the_recorded_fielder() {
        let stadium = Stadium::default();
        let mut positions = FieldingPositions::default();
        let before = stadium
            .replay_fielders_svg([false; 3], positions)
            .to_string();
        positions.set(Position::SS, Base::Second.polar_position());
        let after = stadium
            .replay_fielders_svg([false; 3], positions)
            .to_string();
        let markers = |svg: &str| {
            svg.lines()
                .filter(|line| line.contains("data-position"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let before = markers(&before);
        let after = markers(&after);
        assert_eq!(after.len(), 9);
        for (old, new) in before.iter().zip(&after) {
            assert_eq!(old != new, old.contains(r#"data-position="SS""#));
        }
    }

    #[test]
    fn home_parks_have_continuous_fences_and_roof_specific_wind() {
        for i in 0..12 {
            let park = Stadium::home_park("Test", i);
            assert_eq!(
                park.default_wind().speed_m_per_s,
                if park.is_dome { 0.0 } else { 2.0 }
            );
            for angle in -180..=180 {
                let d = park.fence_distance_at_angle(angle as f64).unwrap();
                assert!(d.is_finite() && d > 0.0);
            }
            for angle in [-45., 45.] {
                assert_f64_approx_eq(
                    park.fence_distance_at_angle(angle).unwrap(),
                    park.foul_pole_distance,
                );
            }
            assert_f64_approx_eq(
                park.fence_distance_at_angle(0.).unwrap(),
                park.center_fence_distance,
            );
        }
    }

    #[test]
    fn fence_comparison_copies_the_exact_boundary_without_moving_or_reclassifying_the_venue() {
        let mut original = Stadium::home_park("Outdoor", 1);
        original.id = 1;
        let mut reference = Stadium::home_park("Dome", 0);
        reference.id = 2;
        let shape_only = original.with_fence_from(&reference, false);
        let full_fence = original.with_fence_from(&reference, true);
        let height_only = original.with_fence_height_from(&reference);
        for adjusted in [&shape_only, &full_fence, &height_only] {
            assert_eq!(adjusted.id, original.id);
            assert_eq!(adjusted.name, original.name);
            assert_eq!(adjusted.is_dome, original.is_dome);
            assert_eq!(adjusted.default_wind().speed_m_per_s, 2.0);
        }
        for adjusted in [&shape_only, &full_fence] {
            assert_eq!(adjusted.foul_pole_distance, reference.foul_pole_distance);
            assert_eq!(adjusted.center_fence_distance, reference.center_fence_distance);
            assert_eq!(adjusted.fence_line, reference.fence_line);
        }
        assert_ne!(original.fence_line, reference.fence_line);
        assert_eq!(shape_only.fence_height, original.fence_height);
        assert_eq!(full_fence.fence_height, reference.fence_height);
        assert_eq!(height_only.fence_height, reference.fence_height);
        assert_eq!(height_only.foul_pole_distance, original.foul_pole_distance);
        assert_eq!(height_only.center_fence_distance, original.center_fence_distance);
        assert_eq!(height_only.fence_line, original.fence_line);
    }

    #[test]
    fn standard_parks_mirror_the_entire_outfield_and_vary_the_alleys() {
        for i in 0..12 {
            let park = Stadium::home_park("Test", i);
            let distance = |angle| {
                park.fence_distance_at_angle(angle)
                    .unwrap_or_else(|e| panic!("park {i}, angle {angle}: {e}"))
            };
            for step in 0..=180 {
                let angle = step as f64 / 4.;
                assert_f64_approx_eq(distance(angle), distance(-angle));
                assert!(distance(angle) <= park.center_fence_distance + 1e-6);
            }
            let other = Stadium::home_park("Test", i + 6);
            assert_eq!(park.foul_pole_distance, other.foul_pole_distance);
            assert_eq!(park.center_fence_distance, other.center_fence_distance);
            assert!((distance(22.5) - other.fence_distance_at_angle(22.5).unwrap()).abs() > 0.5);
        }
    }

    #[test]
    fn build_fence_line_json_round_trips_to_bez_path() {
        let json = Stadium::build_fence_line_json(98.0, 120.0).unwrap();
        let fence_line: BezPath = serde_json::from_str(&json).unwrap();

        assert_path_approx_eq(&fence_line, &Stadium::build_fence_line(98.0, 120.0));
    }

    #[test]
    fn fence_distance_covers_backward_angles_and_backstop() {
        let stadium = Stadium::default();
        for angle in (-180..=180).step_by(5) {
            let distance = stadium.fence_distance_at_angle(f64::from(angle)).unwrap();
            assert!(distance.is_finite() && distance > 0.0, "angle {angle}");
        }
        assert_f64_approx_eq(stadium.fence_distance_at_angle(180.0).unwrap(), 10.0);
        assert_f64_approx_eq(stadium.fence_distance_at_angle(-180.0).unwrap(), 10.0);
    }

    #[test]
    fn fence_distance_at_angle_uses_actual_fence_line() {
        let stadium = Stadium::new(1, "Test Stadium".to_string(), 98.0, 120.0, 2.0);

        let center_distance = stadium.fence_distance_at_angle(0.0).unwrap();
        let right_field_distance = stadium.fence_distance_at_angle(45.0).unwrap();

        assert_f64_approx_eq(center_distance, 120.0);
        assert!(
            right_field_distance < center_distance,
            "right field fence distance {right_field_distance} should be shorter than center {center_distance}"
        );
    }
}
