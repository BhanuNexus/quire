// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

const GRID: f32 = 16.0;
const LINE_WIDTH_ON_GRID: f32 = 1.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Icon {
    Activity,
    Agenda,
    Agent,
    Bookmark,
    BookmarkFilled,
    Branch,
    Calendar,
    Check,
    ChevronDown,
    ChevronRight,
    Close,
    Files,
    Flag,
    Folder,
    Help,
    Hierarchy,
    History,
    Home,
    Inbox,
    Insights,
    Link,
    Note,
    PanelRight,
    Plug,
    Plus,
    Preview,
    Quote,
    Scratch,
    Search,
    Shield,
    ShieldCheck,
    Sidebar,
    Spark,
    Sync,
    Tag,
    Tasks,
    Terminal,
    Today,
    Toolbar,
}

enum Mark {
    Path(&'static [(f32, f32)]),
    Loop(&'static [(f32, f32)]),
    Solid(&'static [(f32, f32)]),
    Ring(f32, f32, f32),
    Dot(f32, f32, f32),
    Frame(f32, f32, f32, f32),
}

use Mark::{Dot, Frame, Loop, Path, Ring, Solid};

const SHIELD: &[(f32, f32)] = &[(8.0, 1.8), (13.2, 3.8), (13.2, 8.0), (11.4, 11.8), (8.0, 14.2), (4.6, 11.8), (2.8, 8.0), (2.8, 3.8)];
const RIBBON: &[(f32, f32)] = &[(4.0, 2.2), (12.0, 2.2), (12.0, 13.8), (8.0, 10.8), (4.0, 13.8)];

impl Icon {
    const fn marks(self) -> &'static [Mark] {
        match self {
            Self::Activity => &[Path(&[(1.5, 8.5), (4.5, 8.5), (6.5, 3.5), (9.5, 12.5), (11.5, 8.5), (14.5, 8.5)])],
            Self::Agenda => &[
                Dot(3.0, 4.0, 1.0),
                Dot(3.0, 8.0, 1.0),
                Dot(3.0, 12.0, 1.0),
                Path(&[(6.0, 4.0), (14.0, 4.0)]),
                Path(&[(6.0, 8.0), (14.0, 8.0)]),
                Path(&[(6.0, 12.0), (11.0, 12.0)]),
            ],
            Self::Agent => &[Loop(&[(8.0, 1.6), (9.6, 6.4), (14.4, 8.0), (9.6, 9.6), (8.0, 14.4), (6.4, 9.6), (1.6, 8.0), (6.4, 6.4)])],
            Self::Bookmark => &[Loop(RIBBON)],
            Self::BookmarkFilled => {
                &[Solid(&[(4.0, 2.2), (8.0, 2.2), (8.0, 10.8), (4.0, 13.8)]), Solid(&[(8.0, 2.2), (12.0, 2.2), (12.0, 13.8), (8.0, 10.8)])]
            }
            Self::Branch => &[
                Ring(4.5, 3.5, 1.7),
                Ring(4.5, 12.5, 1.7),
                Ring(11.5, 5.0, 1.7),
                Path(&[(4.5, 5.2), (4.5, 10.8)]),
                Path(&[(11.5, 6.7), (11.0, 8.4), (9.0, 9.2), (6.0, 9.8), (4.6, 10.8)]),
            ],
            Self::Calendar => &[
                Frame(2.2, 3.2, 13.8, 13.8),
                Path(&[(2.2, 6.6), (13.8, 6.6)]),
                Path(&[(5.2, 1.6), (5.2, 4.4)]),
                Path(&[(10.8, 1.6), (10.8, 4.4)]),
            ],
            Self::Check => &[Path(&[(3.0, 8.4), (6.4, 11.8), (13.0, 4.6)])],
            Self::ChevronDown => &[Path(&[(4.0, 6.2), (8.0, 10.2), (12.0, 6.2)])],
            Self::ChevronRight => &[Path(&[(6.2, 4.0), (10.2, 8.0), (6.2, 12.0)])],
            Self::Close => &[Path(&[(4.2, 4.2), (11.8, 11.8)]), Path(&[(11.8, 4.2), (4.2, 11.8)])],
            Self::Files => &[
                Loop(&[(5.2, 1.8), (10.6, 1.8), (13.6, 4.8), (13.6, 11.4), (5.2, 11.4)]),
                Path(&[(10.4, 2.0), (10.4, 5.0), (13.4, 5.0)]),
                Path(&[(2.6, 4.6), (2.6, 14.2), (10.6, 14.2)]),
            ],
            Self::Flag => &[Path(&[(3.6, 1.8), (3.6, 14.2)]), Loop(&[(3.6, 2.6), (13.0, 2.6), (10.6, 5.8), (13.0, 9.0), (3.6, 9.0)])],
            Self::Folder => &[Loop(&[(1.8, 3.4), (6.2, 3.4), (7.8, 5.2), (14.2, 5.2), (14.2, 12.8), (1.8, 12.8)])],
            Self::Help => &[
                Ring(8.0, 8.0, 6.3),
                Path(&[(6.0, 6.4), (6.5, 5.1), (8.0, 4.6), (9.5, 5.1), (9.9, 6.3), (9.2, 7.4), (8.0, 8.2), (8.0, 9.2)]),
                Dot(8.0, 11.3, 0.9),
            ],
            Self::Hierarchy => &[
                Frame(5.8, 1.8, 10.2, 5.2),
                Frame(1.6, 10.8, 6.0, 14.2),
                Frame(10.0, 10.8, 14.4, 14.2),
                Path(&[(8.0, 5.2), (8.0, 8.0)]),
                Path(&[(3.8, 10.8), (3.8, 8.0), (12.2, 8.0), (12.2, 10.8)]),
            ],
            Self::History => &[Ring(8.0, 8.0, 6.3), Path(&[(8.0, 4.2), (8.0, 8.2), (10.8, 9.8)])],
            Self::Home => &[
                Path(&[(1.6, 8.2), (8.0, 2.2), (14.4, 8.2)]),
                Path(&[(3.4, 6.8), (3.4, 13.8), (12.6, 13.8), (12.6, 6.8)]),
                Path(&[(6.6, 13.8), (6.6, 9.8), (9.4, 9.8), (9.4, 13.8)]),
            ],
            Self::Inbox => &[
                Loop(&[(3.8, 2.6), (12.2, 2.6), (14.2, 8.8), (14.2, 13.4), (1.8, 13.4), (1.8, 8.8)]),
                Path(&[(1.8, 8.8), (5.4, 8.8), (6.4, 10.8), (9.6, 10.8), (10.6, 8.8), (14.2, 8.8)]),
            ],
            Self::Insights => {
                &[Ring(8.0, 6.4, 4.4), Path(&[(6.2, 10.6), (6.2, 12.6), (9.8, 12.6), (9.8, 10.6)]), Path(&[(6.8, 14.6), (9.2, 14.6)])]
            }
            Self::Link => &[
                Path(&[(7.0, 5.0), (9.2, 2.8), (11.6, 2.4), (13.6, 4.4), (13.2, 6.8), (11.0, 9.0)]),
                Path(&[(9.0, 11.0), (6.8, 13.2), (4.4, 13.6), (2.4, 11.6), (2.8, 9.2), (5.0, 7.0)]),
                Path(&[(6.0, 10.0), (10.0, 6.0)]),
            ],
            Self::Note => &[
                Loop(&[(3.4, 1.8), (9.8, 1.8), (12.8, 4.8), (12.8, 14.2), (3.4, 14.2)]),
                Path(&[(5.8, 7.4), (10.4, 7.4)]),
                Path(&[(5.8, 10.4), (10.4, 10.4)]),
            ],
            Self::PanelRight => &[Frame(1.8, 2.8, 14.2, 13.2), Path(&[(10.0, 2.8), (10.0, 13.2)])],
            Self::Plug => &[
                Path(&[(5.6, 1.8), (5.6, 5.0)]),
                Path(&[(10.4, 1.8), (10.4, 5.0)]),
                Loop(&[(3.4, 5.0), (12.6, 5.0), (12.6, 7.6), (10.4, 10.4), (5.6, 10.4), (3.4, 7.6)]),
                Path(&[(8.0, 10.4), (8.0, 14.4)]),
            ],
            Self::Plus => &[Path(&[(8.0, 3.2), (8.0, 12.8)]), Path(&[(3.2, 8.0), (12.8, 8.0)])],
            Self::Preview => &[
                Loop(&[
                    (1.4, 8.0),
                    (3.6, 5.2),
                    (6.2, 3.8),
                    (9.8, 3.8),
                    (12.4, 5.2),
                    (14.6, 8.0),
                    (12.4, 10.8),
                    (9.8, 12.2),
                    (6.2, 12.2),
                    (3.6, 10.8),
                ]),
                Ring(8.0, 8.0, 2.1),
            ],
            Self::Quote => &[
                Path(&[(6.4, 3.6), (4.0, 5.2), (2.8, 8.0), (2.8, 11.6), (6.2, 11.6), (6.2, 8.2), (2.8, 8.2)]),
                Path(&[(13.2, 3.6), (10.8, 5.2), (9.6, 8.0), (9.6, 11.6), (13.0, 11.6), (13.0, 8.2), (9.6, 8.2)]),
            ],
            Self::Scratch => &[Loop(&[(2.4, 13.6), (3.2, 10.4), (11.0, 2.6), (13.4, 5.0), (5.6, 12.8)]), Path(&[(9.4, 4.2), (11.8, 6.6)])],
            Self::Search => &[Ring(7.0, 7.0, 4.6), Path(&[(10.4, 10.4), (14.0, 14.0)])],
            Self::Shield => &[Loop(SHIELD), Path(&[(8.0, 4.8), (8.0, 8.6)]), Dot(8.0, 10.8, 0.9)],
            Self::ShieldCheck => &[Loop(SHIELD), Path(&[(5.4, 7.8), (7.3, 9.7), (10.8, 6.0)])],
            Self::Sidebar => &[Frame(1.8, 2.8, 14.2, 13.2), Path(&[(6.0, 2.8), (6.0, 13.2)])],
            Self::Spark => &[Solid(&[(9.4, 1.4), (3.4, 9.0), (7.6, 9.0)]), Solid(&[(6.6, 14.6), (12.6, 7.0), (8.4, 7.0)])],
            Self::Sync => &[
                Path(&[(13.4, 6.4), (11.8, 3.9), (8.8, 2.6), (5.6, 3.1), (3.2, 5.2)]),
                Path(&[(2.8, 2.2), (3.0, 5.4), (6.2, 5.4)]),
                Path(&[(2.6, 9.6), (4.2, 12.1), (7.2, 13.4), (10.4, 12.9), (12.8, 10.8)]),
                Path(&[(13.2, 13.8), (13.0, 10.6), (9.8, 10.6)]),
            ],
            Self::Tag => &[Loop(&[(2.0, 2.0), (8.2, 2.0), (14.2, 8.0), (8.0, 14.2), (2.0, 8.2)]), Dot(5.3, 5.3, 1.1)],
            Self::Tasks => {
                &[Path(&[(13.8, 7.6), (13.8, 13.8), (2.2, 13.8), (2.2, 2.2), (10.4, 2.2)]), Path(&[(5.2, 7.6), (7.8, 10.2), (14.0, 3.6)])]
            }
            Self::Terminal => {
                &[Frame(1.8, 2.8, 14.2, 13.2), Path(&[(4.6, 6.0), (6.8, 8.0), (4.6, 10.0)]), Path(&[(8.4, 10.2), (11.4, 10.2)])]
            }
            Self::Today => &[
                Ring(8.0, 8.0, 2.9),
                Path(&[(8.0, 1.4), (8.0, 3.0)]),
                Path(&[(8.0, 13.0), (8.0, 14.6)]),
                Path(&[(1.4, 8.0), (3.0, 8.0)]),
                Path(&[(13.0, 8.0), (14.6, 8.0)]),
                Path(&[(3.3, 3.3), (4.5, 4.5)]),
                Path(&[(11.5, 11.5), (12.7, 12.7)]),
                Path(&[(3.3, 12.7), (4.5, 11.5)]),
                Path(&[(11.5, 4.5), (12.7, 3.3)]),
            ],
            Self::Toolbar => &[Frame(1.8, 2.8, 14.2, 13.2), Path(&[(1.8, 6.6), (14.2, 6.6)]), Dot(4.4, 4.7, 0.7), Dot(7.0, 4.7, 0.7)],
        }
    }

    pub(crate) fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        let scale = size / GRID;
        let origin = center - Vec2::splat(size / 2.0);
        let at = |x: f32, y: f32| origin + Vec2::new(x, y) * scale;
        let points = |path: &[(f32, f32)]| path.iter().map(|(x, y)| at(*x, *y)).collect::<Vec<_>>();
        let line = Stroke::new(LINE_WIDTH_ON_GRID * scale, color);
        for mark in self.marks() {
            painter.add(match mark {
                Path(path) => Shape::line(points(path), line),
                Loop(path) => Shape::closed_line(points(path), line),
                Solid(path) => Shape::convex_polygon(points(path), color, Stroke::NONE),
                Ring(x, y, r) => Shape::circle_stroke(at(*x, *y), r * scale, line),
                Dot(x, y, r) => Shape::circle_filled(at(*x, *y), r * scale, color),
                Frame(left, top, right, bottom) => Shape::from(egui::epaint::RectShape::stroke(
                    Rect::from_min_max(at(*left, *top), at(*right, *bottom)),
                    super::tokens::radius::MARK * scale,
                    line,
                    StrokeKind::Middle,
                )),
            });
        }
    }
}
