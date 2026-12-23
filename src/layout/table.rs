use style::computed_values::caption_side;
use style::computed_values::table_layout;
use style::properties::ComputedValues;
use style::values::generics::box_::{BaselineShift, BaselineShiftKeyword};
use style::values::specified::box_::{AlignmentBaseline, DisplayInside};

use super::block::{Space, is_collapsed};
use super::css::{self, solid_margins};
use super::inline::Frag;
use super::{BOTTOM, BorderSide, BoxId, Engine, Kind, LEFT, Level, RIGHT, TOP};

#[derive(Clone, Copy)]
struct Cell {
    id: BoxId,
    row: usize,
    column: usize,
    rows: usize,
    columns: usize,
}

struct Grid {
    rows: Vec<BoxId>,
    cells: Vec<Cell>,
    columns: usize,
    hints: Vec<(usize, BoxId)>,
}

#[derive(Clone, Copy, Default)]
struct Column {
    min: f32,
    max: f32,
    fixed: Option<f32>,
    percent: Option<f32>,
    has_cells: bool,
}

enum VerticalAlign {
    Top,
    Middle,
    Bottom,
    Baseline,
}

fn vertical_align(style: &ComputedValues) -> VerticalAlign {
    let boxes = style.get_box();
    match boxes.baseline_shift {
        BaselineShift::Keyword(BaselineShiftKeyword::Top) => return VerticalAlign::Top,
        BaselineShift::Keyword(BaselineShiftKeyword::Bottom) => return VerticalAlign::Bottom,
        _ => {}
    }

    match boxes.alignment_baseline {
        AlignmentBaseline::Middle => VerticalAlign::Middle,
        _ => VerticalAlign::Baseline,
    }
}

fn wider(first: BorderSide, second: BorderSide) -> BorderSide {
    match second.width > first.width || !first.visible {
        true => second,
        false => first,
    }
}

const NO_BORDER: BorderSide = BorderSide { width: 0.0, color: [0; 4], visible: false };

impl Engine<'_> {
    fn table_spacing(&self, id: BoxId) -> (f32, f32) {
        let style = &self.at(id).style;
        if is_collapsed(style) {
            return (0.0, 0.0);
        }

        let spacing = &style.get_inherited_table().border_spacing.0;

        (spacing.width.0.px(), spacing.height.0.px())
    }

    pub fn collapse_table(&mut self, table: BoxId) {
        if self.at(table).collapsed.is_none() {
            self.build_grid(table);
        }
    }

    fn build_grid(&mut self, table: BoxId) -> Grid {
        let mut sections: [Vec<BoxId>; 3] = Default::default();
        let mut hints = Vec::new();
        let mut next_hint = 0;
        for child in &self.at(table).children {
            let entry = self.at(*child);
            match entry.kind {
                Kind::Row => sections[1].push(*child),
                Kind::RowGroup => {
                    let slot = match entry.style.get_box().display.inside() {
                        DisplayInside::TableHeaderGroup => 0,
                        DisplayInside::TableFooterGroup => 2,
                        _ => 1,
                    };
                    sections[slot].extend(entry.children.iter().filter(|row| self.at(**row).kind == Kind::Row));
                }
                Kind::Column(span) => {
                    let columns = match span {
                        0 => entry.children.clone(),
                        _ => vec![*child],
                    };
                    for column in columns {
                        let Kind::Column(span) = self.at(column).kind else {
                            continue;
                        };

                        hints.extend((0..span as usize).map(|offset| (next_hint + offset, column)));
                        next_hint += span as usize;
                    }
                }
                _ => {}
            }
        }

        let rows = sections.concat();
        let mut grid = Grid { rows, cells: Vec::new(), columns: 0, hints };
        let mut busy: Vec<usize> = Vec::new();
        for (row, row_id) in grid.rows.iter().enumerate() {
            let mut column = 0;
            for cell in &self.at(*row_id).children {
                let Kind::Cell { columns, rows } = self.at(*cell).kind else {
                    continue;
                };

                while busy.get(column).is_some_and(|until| *until > row) {
                    column += 1;
                }

                let columns = columns as usize;
                let rows = match rows {
                    0 => grid.rows.len() - row,
                    count => (count as usize).min(grid.rows.len() - row),
                };
                busy.resize(busy.len().max(column + columns), 0);
                busy[column..column + columns].fill(row + rows);
                grid.cells.push(Cell { id: *cell, row, column, rows, columns });
                column += columns;
            }

            grid.columns = grid.columns.max(column);
        }

        if is_collapsed(&self.at(table).style) && self.at(table).collapsed.is_none() {
            self.collapse_borders(table, &grid);
        }

        grid
    }

    fn collapse_borders(&mut self, table: BoxId, grid: &Grid) {
        let mut slots = vec![None; grid.rows.len() * grid.columns];
        for (index, cell) in grid.cells.iter().enumerate() {
            for row in cell.row..cell.row + cell.rows {
                let start = row * grid.columns + cell.column;
                slots[start..start + cell.columns].fill(Some(index));
            }
        }

        let neighbor = |row: Option<usize>, column: Option<usize>| -> Option<BoxId> {
            let (row, column) = (row?, column.filter(|column| *column < grid.columns)?);

            slots.get(row * grid.columns + column).copied().flatten().map(|index: usize| grid.cells[index].id)
        };
        let of = |id: BoxId, side: usize| css::border_side(&self.at(id).style, side);
        let row_side = |row: usize, side: usize| grid.rows.get(row).map_or(NO_BORDER, |row| of(*row, side));
        let resolve = |cell: &Cell| {
            let (right, below) = (cell.column + cell.columns, cell.row + cell.rows);
            let beside = |own: usize, other: usize, next: Option<BoxId>| {
                wider(of(cell.id, own), next.map_or_else(|| of(table, own), |next| of(next, other)))
            };
            let top = beside(TOP, BOTTOM, neighbor(cell.row.checked_sub(1), Some(cell.column)));
            let above = cell.row.checked_sub(1).map_or(NO_BORDER, |row| row_side(row, BOTTOM));
            let bottom = beside(BOTTOM, TOP, neighbor(Some(below), Some(cell.column)));

            [
                wider(wider(top, row_side(cell.row, TOP)), above),
                beside(RIGHT, LEFT, neighbor(Some(cell.row), Some(right))),
                wider(wider(bottom, row_side(below - 1, BOTTOM)), row_side(below, TOP)),
                beside(LEFT, RIGHT, neighbor(Some(cell.row), cell.column.checked_sub(1))),
            ]
        };
        let resolved: Vec<_> = grid.cells.iter().map(|cell| (*cell, resolve(cell))).collect();
        let mut outer = [NO_BORDER; 4];
        for (cell, mut sides) in resolved {
            let on_edge = [
                cell.row == 0,
                cell.column + cell.columns == grid.columns,
                cell.row + cell.rows == grid.rows.len(),
                cell.column == 0,
            ];
            for side in 0..4 {
                if on_edge[side] {
                    outer[side] = wider(outer[side], sides[side]);
                }
            }

            sides[TOP].visible &= on_edge[TOP];
            sides[LEFT].visible &= on_edge[LEFT];
            self.at_mut(cell.id).collapsed = Some(Box::new(sides));
        }

        for side in &mut outer {
            side.visible = false;
        }

        self.at_mut(table).collapsed = Some(Box::new(outer));
    }

    fn cell_limits(&mut self, id: BoxId) -> Column {
        self.set_frame(id, 0.0);
        let frame = self.at(id).frame_width();
        let (min, max) = self.content_limits(id);
        let style = self.at(id).style.clone();
        let position = style.get_position();
        let extent = css::size(&position.width, None);
        let fixed = self.extent_to_border_box(id, extent, f32::MAX);
        let nowrap_floor = min + frame;

        Column {
            min: nowrap_floor,
            max: fixed.unwrap_or(max + frame).max(nowrap_floor),
            fixed: fixed.map(|width| width.max(nowrap_floor)),
            percent: css::percent_of(&position.width).filter(|percent| *percent > 0.0),
            has_cells: true,
        }
    }

    fn columns(&mut self, grid: &Grid, spacing: f32) -> Vec<Column> {
        let mut columns = vec![Column::default(); grid.columns];
        for (index, hint) in &grid.hints {
            let Some(column) = columns.get_mut(*index) else {
                continue;
            };

            let width = &self.at(*hint).style.get_position().width;
            column.fixed = css::size(width, None).fixed().filter(|width| *width > 0.0);
            column.percent = css::percent_of(width);
            column.max = column.fixed.unwrap_or(0.0);
        }

        for cell in grid.cells.iter().filter(|cell| cell.columns == 1) {
            let limits = self.cell_limits(cell.id);
            let column = &mut columns[cell.column];
            column.has_cells = true;
            column.min = column.min.max(limits.min);
            column.max = column.max.max(limits.max);
            column.fixed = match (column.fixed, limits.fixed) {
                (Some(first), Some(second)) => Some(first.max(second)),
                (first, second) => first.or(second),
            };
            column.percent = match (column.percent, limits.percent) {
                (Some(first), Some(second)) => Some(first.max(second)),
                (first, second) => first.or(second),
            };
        }

        let mut spanning: Vec<_> = grid.cells.iter().filter(|cell| cell.columns > 1).copied().collect();
        spanning.sort_by_key(|cell| cell.columns);
        for cell in spanning {
            let limits = self.cell_limits(cell.id);
            let covered = &mut columns[cell.column..cell.column + cell.columns];
            let gaps = spacing * (cell.columns - 1) as f32;
            spread(covered, limits.min - gaps, |column| &mut column.min);
            spread(covered, limits.max - gaps, |column| &mut column.max);
        }

        for column in &mut columns {
            column.max = column.max.max(column.min);
        }

        columns
    }

    pub fn table_limits(&mut self, id: BoxId) -> (f32, f32) {
        let grid = self.build_grid(id);
        let (gap, _) = self.table_spacing(id);
        let columns = self.columns(&grid, gap);
        let gaps = gap * (grid.columns + 1) as f32 * (grid.columns > 0) as u8 as f32;
        let min: f32 = columns.iter().map(|column| column.min).sum();
        let mut max: f32 = columns.iter().map(|column| column.max).sum();
        let percents: f32 = columns.iter().filter_map(|column| column.percent).sum();
        let rest: f32 = columns.iter().filter(|column| column.percent.is_none()).map(|column| column.max).sum();
        for column in &columns {
            if let Some(percent) = column.percent {
                max = max.max(column.max / percent.min(1.0));
            }
        }

        if percents > 0.0 && rest > 0.0 {
            max = max.max(rest / (1.0 - percents).max(0.01));
        }

        let captions = self.captions(id);
        let caption_min = captions.iter().map(|caption| self.outer_limits(*caption).0).fold(0.0, f32::max);

        ((min + gaps).max(caption_min), (max.min(100_000.0) + gaps).max(caption_min))
    }

    fn captions(&self, id: BoxId) -> Vec<BoxId> {
        self.at(id).children.iter().copied().filter(|child| self.at(*child).kind == Kind::Caption).collect()
    }

    pub fn layout_table(&mut self, id: BoxId, space: &Space) -> f32 {
        let grid = self.build_grid(id);
        let (gap_x, gap_y) = self.table_spacing(id);
        let gaps = gap_x * (grid.columns + 1) as f32;
        let columns = self.columns(&grid, gap_x);
        let min: f32 = columns.iter().map(|column| column.min).sum();
        let available = (space.width - gaps).max(0.0);
        let style = self.at(id).style.clone();
        let fixed_layout = style.get_table().table_layout == table_layout::T::Fixed
            && css::size(&style.get_position().width, Some(1.0)) != css::Extent::Auto;
        let widths = match fixed_layout {
            true => fixed_widths(&columns, &grid, available),
            false => distribute(&columns, available.max(min)),
        };
        let total: f32 = widths.iter().sum::<f32>() + gaps * (grid.columns > 0) as u8 as f32;
        if total > space.width {
            let frame = self.at(id).frame_width();
            self.at_mut(id).w = total + frame;
        }

        let table_width = total.max(space.width);
        let mut offsets = Vec::with_capacity(grid.columns + 1);
        let mut x = gap_x;
        for width in &widths {
            offsets.push(x);
            x += width + gap_x;
        }

        let (bottom_captions, top_captions): (Vec<_>, Vec<_>) =
            self.captions(id).into_iter().partition(|caption| self.is_bottom_caption(*caption));
        let frame_width = self.at(id).w;
        let mut above = 0.0;
        for caption in top_captions {
            above += self.layout_caption(caption, id, frame_width, above);
        }

        let heights = self.row_heights(&grid, &widths, gap_x, gap_y);
        let mut tops = Vec::with_capacity(heights.len());
        let mut y = gap_y;
        for height in &heights {
            tops.push(y);
            y += height + gap_y;
        }

        let mut grid_height = y;
        if heights.is_empty() {
            grid_height = 0.0;
        }

        self.place_rows(id, &grid, &tops, &heights, above, table_width - gap_x * 2.0, gap_x);
        self.place_cells(&grid, &offsets, &tops, &heights, gap_x);

        let frame_height = self.at(id).frame_height();
        let mut below = 0.0;
        for caption in bottom_captions {
            below += self.layout_caption(caption, id, frame_width, above + grid_height + frame_height + below);
        }

        self.at_mut(id).captions = (above, below);

        above + grid_height + below
    }

    fn is_bottom_caption(&self, id: BoxId) -> bool {
        self.at(id).style.get_inherited_table().caption_side == caption_side::T::Bottom
    }

    fn layout_caption(&mut self, id: BoxId, table: BoxId, width: f32, y: f32) -> f32 {
        self.layout_block(id, &Space { width, ..Space::default() }, None);
        let margin = solid_margins(&self.at(id).style, width);
        self.place(id, table, margin[LEFT], y + margin[TOP]);

        self.at(id).h + margin[TOP] + margin[BOTTOM]
    }

    fn row_heights(&mut self, grid: &Grid, widths: &[f32], gap_x: f32, gap_y: f32) -> Vec<f32> {
        let mut heights: Vec<f32> = grid
            .rows
            .iter()
            .map(|row| css::size(&self.at(*row).style.get_position().height, None).fixed().unwrap_or(0.0))
            .collect();
        let mut baselines = vec![(0f32, 0f32); grid.rows.len()];
        for cell in &grid.cells {
            let width = widths[cell.column..cell.column + cell.columns].iter().sum::<f32>()
                + gap_x * (cell.columns - 1) as f32;
            self.at_mut(cell.id).measured = None;
            self.layout_sized(cell.id, width, None, &Space { width, ..Space::default() }, None);
            if cell.rows > 1 {
                continue;
            }

            let height = self.at(cell.id).h;
            heights[cell.row] = heights[cell.row].max(height);
            if matches!(vertical_align(&self.at(cell.id).style), VerticalAlign::Baseline) {
                let baseline = self.first_baseline(cell.id).unwrap_or(height);
                let (above, below) = &mut baselines[cell.row];
                *above = above.max(baseline);
                *below = below.max(height - baseline);
                heights[cell.row] = heights[cell.row].max(*above + *below);
            }
        }

        for cell in grid.cells.iter().filter(|cell| cell.rows > 1) {
            let covered = &heights[cell.row..cell.row + cell.rows];
            let missing = self.at(cell.id).h - covered.iter().sum::<f32>() - gap_y * (cell.rows - 1) as f32;
            if missing > 0.0 {
                heights[cell.row + cell.rows - 1] += missing;
            }
        }

        heights
    }

    #[allow(clippy::too_many_arguments)]
    fn place_rows(
        &mut self,
        table: BoxId,
        grid: &Grid,
        tops: &[f32],
        heights: &[f32],
        above: f32,
        width: f32,
        gap_x: f32,
    ) {
        let left = self.at(table).content_left() + gap_x;
        let top = self.at(table).content_top() + above;
        for (index, row) in grid.rows.iter().enumerate() {
            let entry = self.at_mut(*row);
            entry.w = width;
            entry.h = heights[index];
            self.place(*row, table, left, top + tops[index]);
        }

        for group in self.at(table).children.clone() {
            if self.at(group).kind != Kind::RowGroup {
                continue;
            }

            let rows = self.at(group).children.clone();
            let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
                self.place(group, table, left, top);
                continue;
            };

            let start = self.at(*first).y;
            let end = self.at(*last).y + self.at(*last).h;
            self.place(group, table, left, start);
            let entry = self.at_mut(group);
            entry.w = width;
            entry.h = end - start;
            for row in &rows {
                let y = self.at(*row).y;
                self.place(*row, group, 0.0, y - start);
            }
        }
    }

    fn place_cells(&mut self, grid: &Grid, offsets: &[f32], tops: &[f32], heights: &[f32], gap_x: f32) {
        let mut row_baselines = vec![0f32; grid.rows.len()];
        for cell in &grid.cells {
            if matches!(vertical_align(&self.at(cell.id).style), VerticalAlign::Baseline) {
                let baseline = self.first_baseline(cell.id).unwrap_or(0.0);
                row_baselines[cell.row] = row_baselines[cell.row].max(baseline);
            }
        }

        for cell in &grid.cells {
            let last = cell.row + cell.rows - 1;
            let height = tops[last] + heights[last] - tops[cell.row];
            let natural = self.at(cell.id).h;
            let shift = match vertical_align(&self.at(cell.id).style) {
                VerticalAlign::Top => 0.0,
                VerticalAlign::Middle => (height - self.content_height(cell.id)) / 2.0,
                VerticalAlign::Bottom => height - self.content_height(cell.id),
                VerticalAlign::Baseline => {
                    row_baselines[cell.row] - self.first_baseline(cell.id).unwrap_or(row_baselines[cell.row])
                }
            };
            let entry = self.at_mut(cell.id);
            entry.h = height.max(natural);
            entry.measured = None;
            self.place(cell.id, grid.rows[cell.row], offsets[cell.column] - gap_x, 0.0);
            if shift > 0.01 {
                self.shift_contents(cell.id, shift);
            }
        }
    }

    fn content_height(&self, cell: BoxId) -> f32 {
        let entry = self.at(cell);
        let inline = entry.inline.as_ref().and_then(|inline| inline.lines.last()).map(|line| line.y + line.h);
        let blocks = entry
            .children
            .iter()
            .map(|child| self.at(*child))
            .filter(|child| child.origin == Some(cell) && child.level != Level::Out && !entry.inline_children)
            .map(|child| child.y + child.h - entry.content_top())
            .fold(0.0, f32::max);

        inline.unwrap_or(blocks) + entry.frame_height()
    }

    fn shift_contents(&mut self, cell: BoxId, dy: f32) {
        let mut pending = self.at(cell).children.clone();
        while let Some(id) = pending.pop() {
            if matches!(self.at(id).kind, Kind::Inline) {
                pending.extend(self.at(id).children.iter().copied());
            }

            let entry = self.at_mut(id);
            if entry.origin == Some(cell) {
                entry.y += dy;
            }
        }

        let Some(inline) = &mut self.at_mut(cell).inline else {
            return;
        };

        for line in &mut inline.lines {
            line.y += dy;
        }

        for frag in &mut inline.frags {
            match frag {
                Frag::Text { y, .. } => *y += dy,
                Frag::Box { rect, .. } => rect.y += dy,
                Frag::Atomic => {}
            }
        }
    }
}

fn spread(columns: &mut [Column], wanted: f32, field: fn(&mut Column) -> &mut f32) {
    let current: f32 = columns.iter_mut().map(|column| *field(column)).sum();
    let missing = wanted - current;
    if missing <= 0.0 {
        return;
    }

    let flexible = columns.iter().filter(|column| column.fixed.is_none()).count();
    let weight = |column: &Column| match flexible > 0 && column.fixed.is_some() {
        true => 0.0,
        false => column.max.max(1.0),
    };
    let total: f32 = columns.iter().map(weight).sum();
    for column in columns {
        let share = missing * weight(column) / total;
        *field(column) += share;
    }
}

fn distribute(columns: &[Column], available: f32) -> Vec<f32> {
    let percent_width = |column: &Column| column.percent.map(|percent| (percent * available).max(column.min));
    let guesses: [Vec<f32>; 4] = [
        columns.iter().map(|column| column.min).collect(),
        columns.iter().map(|column| percent_width(column).unwrap_or(column.min)).collect(),
        columns
            .iter()
            .map(|column| percent_width(column).or(column.fixed.map(|_| column.max)).unwrap_or(column.min))
            .collect(),
        columns.iter().map(|column| percent_width(column).unwrap_or(column.max)).collect(),
    ];
    let sums: Vec<f32> = guesses.iter().map(|guess| guess.iter().sum()).collect();
    for index in 1..guesses.len() {
        if sums[index] < available {
            continue;
        }

        let range = sums[index] - sums[index - 1];
        let ratio = match range > 0.0 {
            true => ((available - sums[index - 1]) / range).clamp(0.0, 1.0),
            false => 0.0,
        };
        let blend = |(low, high): (&f32, &f32)| low + (high - low) * ratio;

        return guesses[index - 1].iter().zip(&guesses[index]).map(blend).collect();
    }

    let extra = available - sums[3];
    let is_auto = |column: &Column| (column.has_cells || column.max > 0.0) && column.fixed.is_none() && column.percent.is_none();
    let has_auto = columns.iter().any(is_auto);
    let has_fixed = columns.iter().any(|column| column.percent.is_none());
    let weight = |column: &Column| {
        let grows = match (has_auto, has_fixed) {
            (true, _) => is_auto(column),
            (false, true) => column.percent.is_none(),
            (false, false) => true,
        };

        match grows {
            true => column.max.max(0.01),
            false => 0.0,
        }
    };
    let total: f32 = columns.iter().map(weight).sum();

    guesses[3].iter().zip(columns).map(|(width, column)| width + extra * weight(column) / total.max(0.01)).collect()
}

fn fixed_widths(columns: &[Column], grid: &Grid, available: f32) -> Vec<f32> {
    let in_first_row = |index: usize| {
        grid.cells.iter().any(|cell| cell.row == 0 && cell.columns == 1 && cell.column == index)
            || grid.hints.iter().any(|(column, _)| *column == index)
    };
    let given: Vec<Option<f32>> = columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let width = column.percent.map(|percent| percent * available).or(column.fixed);

            width.filter(|_| in_first_row(index))
        })
        .collect();
    let used: f32 = given.iter().flatten().sum();
    let open = given.iter().filter(|width| width.is_none()).count();
    let share = (available - used).max(0.0) / open.max(1) as f32;
    let stretch = match open == 0 && used > 0.0 {
        true => available / used,
        false => 1.0,
    };

    given.iter().map(|width| width.map_or(share, |width| width * stretch)).collect()
}
