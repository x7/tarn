pub struct Mask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub data: Box<[u8]>,
}

pub struct Rasterizer {
    width: usize,
    height: usize,
    cover: Vec<f32>,
    origin: (f32, f32),
}

pub type Point = (f32, f32);

pub enum Segment {
    Line(Point, Point),
    Quad(Point, Point, Point),
    Cubic(Point, Point, Point, Point),
}

impl Segment {
    fn points(&self) -> Vec<Point> {
        match *self {
            Segment::Line(a, b) => vec![a, b],
            Segment::Quad(a, b, c) => vec![a, b, c],
            Segment::Cubic(a, b, c, d) => vec![a, b, c, d],
        }
    }
}

pub fn rasterize(segments: &[Segment]) -> Option<Mask> {
    let mut min = (f32::MAX, f32::MAX);
    let mut max = (f32::MIN, f32::MIN);
    for point in segments.iter().flat_map(Segment::points) {
        min = (min.0.min(point.0), min.1.min(point.1));
        max = (max.0.max(point.0), max.1.max(point.1));
    }

    if min.0 >= max.0 || min.1 >= max.1 {
        return None;
    }

    let left = min.0.floor() as i32 - 1;
    let top = min.1.floor() as i32 - 1;
    let width = (max.0.ceil() as i32 - left + 1) as usize;
    let height = (max.1.ceil() as i32 - top + 1) as usize;
    if width > 4096 || height > 4096 {
        return None;
    }

    let mut raster = Rasterizer {
        width,
        height,
        cover: vec![0.0; width * height + 2],
        origin: (left as f32, top as f32),
    };
    for segment in segments {
        raster.segment(segment);
    }

    Some(Mask { left, top, width: width as u32, height: height as u32, data: raster.finish() })
}

fn lerp(a: Point, b: Point, t: f32) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn curve_steps(bend: f32) -> usize {
    (bend.sqrt() * 1.6).ceil().clamp(1.0, 32.0) as usize
}

impl Rasterizer {
    fn segment(&mut self, segment: &Segment) {
        match *segment {
            Segment::Line(a, b) => self.line(a, b),
            Segment::Quad(a, b, c) => {
                let bend = (a.0 - 2.0 * b.0 + c.0).abs() + (a.1 - 2.0 * b.1 + c.1).abs();
                self.curve(curve_steps(bend), a, |t| lerp(lerp(a, b, t), lerp(b, c, t), t));
            }
            Segment::Cubic(a, b, c, d) => {
                let bend = (a.0 - b.0 - c.0 + d.0).abs()
                    + (a.1 - b.1 - c.1 + d.1).abs()
                    + (a.0 - 2.0 * b.0 + c.0).abs()
                    + (a.1 - 2.0 * b.1 + c.1).abs();
                self.curve(curve_steps(bend * 2.0), a, |t| {
                    let ab = lerp(a, b, t);
                    let bc = lerp(b, c, t);
                    let cd = lerp(c, d, t);

                    lerp(lerp(ab, bc, t), lerp(bc, cd, t), t)
                });
            }
        }
    }

    fn curve(&mut self, steps: usize, start: Point, at: impl Fn(f32) -> Point) {
        let mut previous = start;
        for step in 1..=steps {
            let next = at(step as f32 / steps as f32);
            self.line(previous, next);
            previous = next;
        }
    }

    fn line(&mut self, from: Point, to: Point) {
        let from = (from.0 - self.origin.0, from.1 - self.origin.1);
        let to = (to.0 - self.origin.0, to.1 - self.origin.1);
        if from.1 == to.1 {
            return;
        }

        let (direction, upper, lower) = match from.1 < to.1 {
            true => (1.0, from, to),
            false => (-1.0, to, from),
        };
        let slope = (lower.0 - upper.0) / (lower.1 - upper.1);
        let mut x = upper.0;
        let last_row = (lower.1.ceil() as usize).min(self.height);
        for row in upper.1 as usize..last_row {
            let row_top = (row as f32).max(upper.1);
            let row_bottom = ((row + 1) as f32).min(lower.1);
            let height = row_bottom - row_top;
            let next_x = x + slope * height;
            self.span(row, direction * height, x.min(next_x), x.max(next_x));
            x = next_x;
        }
    }

    fn span(&mut self, row: usize, area: f32, left: f32, right: f32) {
        let base = row * self.width;
        let first = left.floor();
        let first_cell = first as usize;
        let last_cell = right.ceil() as usize;
        if last_cell <= first_cell + 1 {
            let middle = 0.5 * (left + right) - first;
            self.cover[base + first_cell] += area - area * middle;
            self.cover[base + first_cell + 1] += area * middle;
            return;
        }

        let inverse = 1.0 / (right - left);
        let left_part = 1.0 - (left - first);
        let first_area = 0.5 * inverse * left_part * left_part;
        let right_part = right - right.ceil() + 1.0;
        let last_area = 0.5 * inverse * right_part * right_part;
        self.cover[base + first_cell] += area * first_area;
        if last_cell == first_cell + 2 {
            self.cover[base + first_cell + 1] += area * (1.0 - first_area - last_area);
            self.cover[base + first_cell + 2] += area * last_area;
            return;
        }

        let second_area = inverse * (1.5 - (left - first));
        self.cover[base + first_cell + 1] += area * (second_area - first_area);
        for cell in first_cell + 2..last_cell - 1 {
            self.cover[base + cell] += area * inverse;
        }

        let before_last = second_area + (last_cell - first_cell - 3) as f32 * inverse;
        self.cover[base + last_cell - 1] += area * (1.0 - before_last - last_area);
        self.cover[base + last_cell] += area * last_area;
    }

    fn finish(self) -> Box<[u8]> {
        let mut total = 0.0;
        self.cover[..self.width * self.height]
            .iter()
            .map(|cell| {
                total += cell;

                (total.abs().min(1.0) * 255.0 + 0.5) as u8
            })
            .collect()
    }
}
