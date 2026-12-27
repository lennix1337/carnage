//! Blood-lang equivalent of `derive-soa.blood.txt`:
//! Compile-time Struct-of-Arrays (`SoA`) column layout generated via a zero-overhead macro.

macro_rules! define_soa {
    (
        $(#[$meta:meta])*
        pub struct $name:ident -> $soa:ident {
            $(pub $field:ident : $ty:ty),* $(,)?
        }
    ) => {
        $(#[$meta])*
        pub struct $name {
            $(pub $field: $ty),*
        }

        #[derive(Debug, Default, Clone, PartialEq, Eq)]
        pub struct $soa {
            $($field: Vec<$ty>),*
        }

        impl $soa {
            pub fn new() -> Self {
                Self::default()
            }

            pub fn with_capacity(cap: usize) -> Self {
                Self {
                    $($field: Vec::with_capacity(cap),)*
                }
            }

            pub fn push(&mut self, row: $name) {
                $(self.$field.push(row.$field);)*
            }

            $(
                #[inline]
                pub fn $field(&self) -> &[$ty] {
                    &self.$field
                }
            )*

            pub fn len(&self) -> usize {
                [$(self.$field.len()),*].into_iter().next().unwrap_or(0)
            }

            pub fn is_empty(&self) -> bool {
                self.len() == 0
            }
        }
    };
}

define_soa! {
    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    pub struct Star -> StarSoA {
        pub x: u8,
        pub y: u8,
    }
}

pub fn pack(rows: &[Star]) -> StarSoA {
    let mut stars = StarSoA::with_capacity(rows.len());
    for &row in rows {
        stars.push(row);
    }
    stars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_star_columns_keep_row_order() {
        let rows = [Star { x: 3, y: 8 }, Star { x: 6, y: 1 }];
        let stars = pack(&rows);
        assert_eq!(stars.x(), &[3, 6]);
        assert_eq!(stars.y(), &[8, 1]);
        assert_eq!(stars.len(), 2);
    }
}
