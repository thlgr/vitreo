use super::{container_with_kind, label, ContainerKind, Element};

/// Size of a single CSS Grid track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Track {
    /// Fixed size in pixels (CSS `120px`).
    Px(i32),
    /// Fractional share of remaining space (CSS `1fr`, `2fr`).
    Fr(f32),
    /// Intrinsic size of the items in this track (CSS `auto`).
    Auto,
    /// At least `min` pixels, sharing leftover space by `fr` (CSS `minmax(minpx, Nfr)`).
    MinMax(i32, f32),
}

/// Column or row template for a [`grid`] container.
#[derive(Clone, Debug, PartialEq)]
pub enum GridTracks {
    List(Vec<Track>),
    /// CSS `repeat(auto-fill, minmax(min_px, 1fr))`.
    AutoFill(i32),
    /// CSS `repeat(auto-fit, minmax(min_px, 1fr))`.
    AutoFit(i32),
}

impl From<usize> for GridTracks {
    fn from(count: usize) -> Self {
        Self::List(vec![Track::Fr(1.0); count.max(1)])
    }
}

impl From<Track> for GridTracks {
    fn from(track: Track) -> Self {
        Self::List(vec![track])
    }
}

impl From<Vec<Track>> for GridTracks {
    fn from(tracks: Vec<Track>) -> Self {
        Self::List(tracks)
    }
}

impl From<&[Track]> for GridTracks {
    fn from(tracks: &[Track]) -> Self {
        Self::List(tracks.to_vec())
    }
}

impl<const N: usize> From<[Track; N]> for GridTracks {
    fn from(tracks: [Track; N]) -> Self {
        Self::List(tracks.to_vec())
    }
}

/// Stored in `Cold` on grid and table containers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridSpec {
    pub cols: Option<GridTracks>,
    pub rows: Option<GridTracks>,
    pub col_gap: Option<i32>,
    pub row_gap: Option<i32>,
}

/// Placement of a grid item or table cell (`col_span`/`row_span` also act as HTML `colspan`/`rowspan`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridItem {
    /// 1-based column start (`0` = auto-placed).
    pub col_start: u16,
    /// Number of columns spanned (`>= 1`).
    pub col_span: u16,
    /// 1-based row start (`0` = auto-placed).
    pub row_start: u16,
    /// Number of rows spanned (`>= 1`).
    pub row_span: u16,
}

impl Default for GridItem {
    fn default() -> Self {
        Self { col_start: 0, col_span: 1, row_start: 0, row_span: 1 }
    }
}

/// Content accepted by [`th`] and [`td`]: either a string or any [`Element`].
pub trait IntoCell {
    fn into_cell(self) -> Element;
    fn into_header_cell(self) -> Element
    where
        Self: Sized,
    {
        self.into_cell()
    }
}

impl IntoCell for Element {
    fn into_cell(self) -> Element {
        self
    }
}

impl IntoCell for &str {
    fn into_cell(self) -> Element {
        label(self)
    }

    fn into_header_cell(self) -> Element {
        label(self).font_weight(600)
    }
}

impl IntoCell for String {
    fn into_cell(self) -> Element {
        label(self)
    }

    fn into_header_cell(self) -> Element {
        label(self).font_weight(600)
    }
}

/// A CSS Grid container (`display: grid`). Configure tracks with `.grid_cols(...)`, `.grid_rows(...)`,
/// `.grid_auto_fill(min_px)`, `.grid_auto_fit(min_px)`, `.gap(...)`, `.col_gap(...)`, `.row_gap(...)`.
pub fn grid(children: impl IntoIterator<Item = Element>) -> Element {
    container_with_kind(true, ContainerKind::Grid, children)
}

/// An HTML-like table container (`<table>`) with intrinsic column auto-sizing across rows.
/// Accepts [`thead`], [`tbody`], or [`tr`] children directly.
pub fn table(children: impl IntoIterator<Item = Element>) -> Element {
    container_with_kind(true, ContainerKind::Table, children)
}

/// Table header row group (`<thead>`).
pub fn thead(children: impl IntoIterator<Item = Element>) -> Element {
    container_with_kind(true, ContainerKind::TableHead, children)
}

/// Table body row group (`<tbody>`).
pub fn tbody(children: impl IntoIterator<Item = Element>) -> Element {
    container_with_kind(true, ContainerKind::TableBody, children)
}

/// Table row (`<tr>`). Accepts [`th`] or [`td`] cells (or any `Element`).
pub fn tr(children: impl IntoIterator<Item = Element>) -> Element {
    container_with_kind(false, ContainerKind::TableRow, children)
}

/// Table header cell (`<th>`): bold text with comfortable cell padding by default.
pub fn th(content: impl IntoCell) -> Element {
    container_with_kind(true, ContainerKind::TableHeaderCell, [content.into_header_cell()])
        .padding_x(12)
        .padding_y(8)
}

/// Table data cell (`<td>`): comfortable cell padding by default.
pub fn td(content: impl IntoCell) -> Element {
    container_with_kind(true, ContainerKind::TableCell, [content.into_cell()])
        .padding_x(12)
        .padding_y(8)
}

impl Element {
    fn mutate_grid(&self, method: &str, f: impl FnOnce(&mut GridSpec)) {
        let c = self.container_node(method);
        assert!(
            matches!(c.kind, ContainerKind::Grid | ContainerKind::Table),
            "{method}() requires a grid or table container"
        );
        let cold = c.cold_mut();
        let mut slot = cold.borrow_mut(|s| &s.grid);
        let spec = slot.get_or_insert_with(|| Box::new(GridSpec::default()));
        f(spec);
    }

    /// Sets `grid-template-columns` (e.g. `.grid_cols(3)` or `.grid_cols([Track::Px(180), Track::Fr(1.0)])`).
    pub fn grid_cols(self, tracks: impl Into<GridTracks>) -> Element {
        {
            let c = self.container_node("grid_cols");
            assert!(c.kind == ContainerKind::Grid, "grid_cols() requires a grid container");
        }
        let tracks = tracks.into();
        self.mutate_grid("grid_cols", |g| g.cols = Some(tracks));
        self
    }

    /// Sets `grid-template-rows`.
    pub fn grid_rows(self, tracks: impl Into<GridTracks>) -> Element {
        {
            let c = self.container_node("grid_rows");
            assert!(c.kind == ContainerKind::Grid, "grid_rows() requires a grid container");
        }
        let tracks = tracks.into();
        self.mutate_grid("grid_rows", |g| g.rows = Some(tracks));
        self
    }

    /// Responsive `repeat(auto-fill, minmax(min_px, 1fr))` column template.
    pub fn grid_auto_fill(self, min_px: i32) -> Element {
        self.grid_cols(GridTracks::AutoFill(min_px.max(1)))
    }

    /// Responsive `repeat(auto-fit, minmax(min_px, 1fr))` column template.
    pub fn grid_auto_fit(self, min_px: i32) -> Element {
        self.grid_cols(GridTracks::AutoFit(min_px.max(1)))
    }

    /// Horizontal gap between columns in a [`grid`] or [`table`].
    pub fn col_gap(self, px: i32) -> Element {
        self.mutate_grid("col_gap", |g| g.col_gap = Some(px.max(0)));
        self
    }

    /// Vertical gap between rows in a [`grid`] or [`table`].
    pub fn row_gap(self, px: i32) -> Element {
        self.mutate_grid("row_gap", |g| g.row_gap = Some(px.max(0)));
        self
    }

    fn mutate_grid_item(&self, f: impl FnOnce(&mut GridItem)) {
        self.with_box(|b| {
            let mut item = b.grid_item.get();
            f(&mut item);
            b.cold_mut().set(|c| &c.grid_item, item);
        });
    }

    /// Spans `n` columns (CSS `grid-column: span n` or HTML `colspan`).
    pub fn col_span(self, n: u16) -> Element {
        self.mutate_grid_item(|it| it.col_span = n.max(1));
        self
    }

    /// Spans `n` rows (CSS `grid-row: span n` or HTML `rowspan`).
    pub fn row_span(self, n: u16) -> Element {
        self.mutate_grid_item(|it| it.row_span = n.max(1));
        self
    }

    /// Places a grid item at 1-based column `start` (CSS `grid-column: start`).
    pub fn grid_col(self, start: u16) -> Element {
        self.mutate_grid_item(|it| it.col_start = start);
        self
    }

    /// Places a grid item at 1-based column `start` spanning `span` columns (`grid-column: start / span n`).
    pub fn grid_col_span(self, start: u16, span: u16) -> Element {
        self.mutate_grid_item(|it| {
            it.col_start = start;
            it.col_span = span.max(1);
        });
        self
    }

    /// Places a grid item at 1-based row `start` (CSS `grid-row: start`).
    pub fn grid_row(self, start: u16) -> Element {
        self.mutate_grid_item(|it| it.row_start = start);
        self
    }

    /// Places a grid item at 1-based row `start` spanning `span` rows (`grid-row: start / span n`).
    pub fn grid_row_span(self, start: u16, span: u16) -> Element {
        self.mutate_grid_item(|it| {
            it.row_start = start;
            it.row_span = span.max(1);
        });
        self
    }
}
