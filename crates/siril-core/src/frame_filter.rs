// SPDX-License-Identifier: GPL-3.0-or-later
// Sequence selection follows Siril src/core/sequence_filtering.c.
// Copyright (C) 2005-2011 Francois Meyer; Copyright (C) 2012-2021 team free-astro.

use crate::sequence::Sequence;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Fwhm,
    WeightedFwhm,
    Roundness,
    Quality,
}

impl Metric {
    pub const ALL: [Self; 4] = [
        Self::Fwhm,
        Self::WeightedFwhm,
        Self::Roundness,
        Self::Quality,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fwhm => "FWHM",
            Self::WeightedFwhm => "Weighted FWHM",
            Self::Roundness => "Roundness",
            Self::Quality => "Quality",
        }
    }

    fn lower_better(self) -> bool {
        matches!(self, Self::Fwhm | Self::WeightedFwhm)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Limit {
    Value(f32),
    BestPercent(f32),
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Filters([Option<Limit>; 4]);

impl Filters {
    pub fn get(self, metric: Metric) -> Option<Limit> {
        self.0[metric as usize]
    }

    pub fn set(&mut self, metric: Metric, limit: Option<Limit>) {
        self.0[metric as usize] = limit;
    }

    pub fn select(
        self,
        sequence: &Sequence,
        layer: Option<char>,
        included_only: bool,
    ) -> io::Result<Vec<usize>> {
        let mut selected: Vec<_> = sequence
            .frames()
            .iter()
            .enumerate()
            .filter_map(|(index, frame)| (!included_only || frame.included()).then_some(index))
            .collect();
        if self.0.iter().all(Option::is_none) {
            return Ok(selected);
        }
        let layer = layer.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "frame filters require a registration layer",
            )
        })?;
        let rows = sequence.registration_metrics(layer)?;
        for metric in Metric::ALL {
            let Some(limit) = self.get(metric) else {
                continue;
            };
            let lower = metric.lower_better();
            let value = |row: &[f64; 4]| row[metric as usize];
            let cutoff = match limit {
                Limit::Value(n) if n.is_finite() && n > 0.0 => f64::from(n),
                Limit::BestPercent(p) if p.is_finite() && p > 0.0 && p <= 100.0 => {
                    // Upstream derives each threshold from the entire registration layer,
                    // before combining it with frame inclusion and the other filters.
                    let sentinel = if lower { f64::MAX } else { f64::MIN_POSITIVE };
                    let mut scores: Vec<_> = rows
                        .iter()
                        .map(value)
                        .map(|x| if x > 0.0 { x } else { sentinel })
                        .collect();
                    let available = if lower {
                        scores.iter().filter(|&&x| x != sentinel).count()
                    } else {
                        scores.len()
                    };
                    if available == 0 {
                        return Ok(Vec::new());
                    }
                    let quantile = if lower {
                        f64::from(p)
                    } else {
                        100.0 - f64::from(p)
                    };
                    let index = (quantile * (available - 1) as f64 / 100.0) as usize;
                    *scores.select_nth_unstable_by(index, f64::total_cmp).1
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid frame filter threshold",
                    ));
                }
            };
            selected.retain(|&i| {
                let x = value(&rows[i]);
                x > 0.0 && if lower { x <= cutoff } else { x >= cutoff }
            });
        }
        Ok(selected)
    }
}
