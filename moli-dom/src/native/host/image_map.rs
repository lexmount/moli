use super::{DomHandle, DomHost};
use crate::forms::parse_html_floating_point_prefix;

impl DomHost {
    fn first_image_map_named(&self, root: DomHandle, name: &str) -> Option<DomHandle> {
        self.element_handles_by_id_or_name_matching_in_subtree(root, name, |candidate| {
            self.is_html_element_named(candidate, "map")
        })
        .into_iter()
        .find(|&candidate| self.is_html_element_named(candidate, "map"))
    }

    /// Resolve a live hash-name reference within the image's own tree.
    pub fn image_map_for_image(&self, image: DomHandle) -> Option<DomHandle> {
        let element = self.element(image)?;
        if !element.is_html_element("img") {
            return None;
        }
        let (_, name) = element.attribute("usemap")?.split_once('#')?;
        if name.is_empty() {
            return None;
        }
        self.first_image_map_named(self.root_node_handle(image)?, name)
    }

    /// The first area in tree order wins, even when it has no href.
    pub fn image_map_area_at(&self, map: DomHandle, x: f64, y: f64) -> Option<DomHandle> {
        self.dom.light_subtree_handles(map, false).find(|&handle| {
            self.element(handle).is_some_and(|area| {
                area.is_html_element("area")
                    && area_contains(
                        area.attribute("shape").unwrap_or_default(),
                        area.attribute("coords").unwrap_or_default(),
                        x,
                        y,
                    )
            })
        })
    }

    pub fn image_map_image_for_area(&self, area: DomHandle) -> Option<DomHandle> {
        let map = std::iter::successors(self.parent_node(area), |&node| self.parent_node(node))
            .find(|&node| self.is_html_element_named(node, "map"))?;
        let root = self.root_node_handle(map)?;
        let map_element = self.element(map)?;
        let names = [map_element.id(), map_element.name_attribute()].map(|name| {
            let name = name.filter(|name| !name.is_empty())?;
            let first_map = self.first_image_map_named(root, name);
            (first_map == Some(map)).then_some(name)
        });
        if names == [None, None] {
            return None;
        }
        self.dom
            .light_subtree_handles(root, false)
            .find(|&candidate| {
                self.element(candidate).is_some_and(|element| {
                    element.is_html_element("img")
                        && element
                            .attribute("usemap")
                            .and_then(|value| value.split_once('#'))
                            .is_some_and(|(_, fragment)| names.contains(&Some(fragment)))
                })
            })
    }
}

// HTML's list of floating-point numbers skips garbage before each number.
// A nonempty token that fails to parse contributes zero, not a missing item.
fn coordinates(value: &str) -> impl Iterator<Item = f64> + '_ {
    value
        .split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';')
        .filter(|token| !token.is_empty())
        .map(|token| {
            let number =
                token.trim_start_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-');
            parse_html_floating_point_prefix(number)
                .filter(|value| value.is_finite())
                .unwrap_or(0.0)
        })
}

fn area_contains(shape: &str, coords: &str, x: f64, y: f64) -> bool {
    if shape.eq_ignore_ascii_case("default") {
        return true;
    }
    let mut values = coordinates(coords);
    if shape.eq_ignore_ascii_case("poly") || shape.eq_ignore_ascii_case("polygon") {
        return polygon_contains(values, x, y);
    }
    let (Some(left), Some(top), Some(third)) = (values.next(), values.next(), values.next()) else {
        return false;
    };
    if shape.eq_ignore_ascii_case("circle") || shape.eq_ignore_ascii_case("circ") {
        return third > 0.0 && (x - left).hypot(y - top) <= third;
    }
    let Some(fourth) = values.next() else {
        return false;
    };
    // Rectangle is also the missing and invalid value default.
    (left.min(third)..=left.max(third)).contains(&x)
        && (top.min(fourth)..=top.max(fourth)).contains(&y)
}

fn polygon_contains(mut coords: impl Iterator<Item = f64>, x: f64, y: f64) -> bool {
    let mut points = std::iter::from_fn(|| Some((coords.next()?, coords.next()?)));
    let (Some(first), Some(second), Some(third)) = (points.next(), points.next(), points.next())
    else {
        return false;
    };
    // Close the polygon and count ray crossings using the even-odd rule.
    let mut inside = false;
    let mut from = first;
    for to in [second, third].into_iter().chain(points).chain([first]) {
        let (x1, y1) = from;
        let (x2, y2) = to;
        if y1 == y2 {
            if y == y1 && (x1.min(x2)..=x1.max(x2)).contains(&x) {
                return true;
            }
        } else if (y1.min(y2)..=y1.max(y2)).contains(&y) {
            let crossing = x1 + (y - y1) / (y2 - y1) * (x2 - x1);
            if x == crossing {
                return true;
            }
            if x < crossing && (y1 > y) != (y2 > y) {
                inside = !inside;
            }
        }
        from = to;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::{area_contains, coordinates};

    #[test]
    fn image_map_coordinates_use_html_tokens_and_numeric_prefixes() {
        assert_eq!(
            coordinates(" ;,junk2px,, 2e1; -.25 garbage,1e999,3\u{b}5").collect::<Vec<_>>(),
            [2.0, 20.0, -0.25, 0.0, 0.0, 3.0]
        );
    }

    #[test]
    fn image_map_shapes_respect_bounds_and_the_even_odd_rule() {
        assert!(area_contains("invalid", "10,10,2,2,0", 2.0, 10.0));
        assert!(area_contains("CIRC", "20,40,10", 26.0, 48.0));
        assert!(!area_contains("circle", "20,40,0", 20.0, 40.0));
        assert!(!area_contains("poly", "1,2,3,4,5", 1.0, 2.0));
        let star = "100,100,200,100,100,200,150,50,200,200,9";
        assert!(area_contains("polygon", star, 150.0, 51.0));
        assert!(area_contains("poly", star, 175.0, 125.0));
        assert!(!area_contains("poly", star, 150.0, 125.0));
    }
}
