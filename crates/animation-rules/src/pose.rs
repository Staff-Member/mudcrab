//! Turns the clips that play into one position for each bone.

use crate::{
    clip::{AnimationClip, TransformSample},
    player::Share,
};

/// One clip that counts towards the pose.
pub struct Layer<'a> {
    pub clip: &'a AnimationClip,
    /// Seconds from the start of the clip's file.
    pub time: f32,
    pub weight: f32,
    /// What counts on each bone, from each blend above the clip that has such weights.
    pub masks: Vec<&'a Share>,
}

/// The bones by their number in the skeleton. A bone that no clip moves has no answer. The weights
/// of each bone are brought to 1 on their own, because a mask can leave some clips out.
///
/// An additive clip changes a pose instead of making one, and nothing here adds it yet.
pub fn pose(layers: &[Layer], bones: usize) -> Vec<Option<TransformSample>> {
    let mut sums = vec![Sum::default(); bones];
    for layer in layers {
        if layer.clip.blend_hint != 0 {
            continue;
        }
        let frame = (layer.time * layer.clip.frames_per_second).max(0.0);
        let last = layer.clip.frame_count.saturating_sub(1) as usize;
        let from = (frame as usize).min(last);
        let to = (from + 1).min(last);
        let share = if to > from { frame - from as f32 } else { 0.0 };
        for track in &layer.clip.tracks {
            let bone = usize::from(track.bone_index);
            let mask = |mask: &&Share| mask.of(bone);
            let weight = layer.weight * layer.masks.iter().map(mask).product::<f32>();
            if weight <= 0.0 {
                continue;
            }
            if let (Some(sum), Some(a), Some(b)) = (
                sums.get_mut(bone),
                track.samples.get(from),
                track.samples.get(to),
            ) {
                sum.add(a, weight * (1.0 - share));
                sum.add(b, weight * share);
            }
        }
    }
    sums.into_iter().map(Sum::finish).collect()
}

#[derive(Clone, Default)]
struct Sum {
    weight: f32,
    translation: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
}

impl Sum {
    fn add(&mut self, sample: &TransformSample, weight: f32) {
        self.weight += weight;
        for (sum, value) in self.translation.iter_mut().zip(sample.translation) {
            *sum += value * weight;
        }
        for (sum, value) in self.scale.iter_mut().zip(sample.scale) {
            *sum += value * weight;
        }
        // A rotation and its negative are the same turn; the nearer one is added.
        let pairs = self.rotation.iter().zip(sample.rotation);
        let along: f32 = pairs.map(|(sum, value)| sum * value).sum();
        let weight = if along < 0.0 { -weight } else { weight };
        for (sum, value) in self.rotation.iter_mut().zip(sample.rotation) {
            *sum += value * weight;
        }
    }

    fn finish(self) -> Option<TransformSample> {
        let length = self.rotation.iter().map(|value| value * value).sum::<f32>();
        let length = length.sqrt();
        (self.weight > 0.0 && length > 1e-6).then(|| TransformSample {
            translation: self.translation.map(|value| value / self.weight),
            rotation: self.rotation.map(|value| value / length),
            scale: self.scale.map(|value| value / self.weight),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::TransformTrack;

    fn clip(bones: &[u16], places: &[f32], turn: f32) -> AnimationClip {
        let samples: Vec<_> = places
            .iter()
            .map(|place| TransformSample {
                translation: [*place, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, turn],
                scale: [1.0; 3],
            })
            .collect();
        AnimationClip {
            blend_hint: 0,
            name: String::new(),
            original_skeleton_name: String::new(),
            duration_seconds: (places.len() - 1) as f32,
            frame_count: places.len() as u32,
            frames_per_second: 1.0,
            tracks: bones
                .iter()
                .map(|&bone_index| TransformTrack {
                    bone_index,
                    bone_name: None,
                    samples: samples.clone(),
                })
                .collect(),
            notes: Vec::new(),
        }
    }

    fn layer(clip: &AnimationClip, time: f32, weight: f32) -> Layer<'_> {
        Layer {
            clip,
            time,
            weight,
            masks: Vec::new(),
        }
    }

    #[test]
    fn clips_share_a_bone_by_weight_and_masks() {
        // The second clip holds the same turn as the first, written with the other sign.
        let (a, b) = (clip(&[0, 1], &[0.0, 10.0], 1.0), clip(&[1], &[100.0], -1.0));
        let x = |layers: &[Layer], bone: usize| pose(layers, 3)[bone].map(|at| at.translation[0]);
        assert_eq!(x(&[layer(&a, 0.25, 1.0)], 0), Some(2.5));
        assert_eq!(x(&[layer(&a, 9.0, 1.0)], 0), Some(10.0), "past the end");
        let both = [layer(&a, 1.0, 0.25), layer(&b, 0.0, 0.75)];
        assert_eq!(x(&both, 0), Some(10.0), "only one clip has this bone");
        assert_eq!(x(&both, 1), Some(77.5));
        assert_eq!(x(&both, 2), None);
        assert_eq!(pose(&both, 3)[1].unwrap().rotation, [0.0, 0.0, 0.0, 1.0]);
        let share = Share {
            bones: vec![1.0, 0.0],
            rest: 1.0,
        };
        let masked = [
            Layer {
                masks: vec![&share],
                ..layer(&a, 1.0, 0.5)
            },
            layer(&b, 0.0, 0.5),
        ];
        assert_eq!(x(&masked, 0), Some(10.0));
        assert_eq!(x(&masked, 1), Some(100.0));
    }
}
