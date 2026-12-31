//! Skyrim's animations for the converted world: which clips an actor uses, and clips as GLB files.
//!
//! The decoder itself is [`animation_rules::clip`].

pub mod authoring;
pub mod glb;
pub mod idle_defaults;

pub use animation_rules::clip::*;
pub use glb::{is_animation_output, write_clip_glb};

#[cfg(test)]
mod tests {
    use super::*;
    use animation_rules::packfile::Packfile;
    use project_wormhole_nif::nif_file::NifFile;
    use std::{
        collections::BTreeSet,
        path::{Path, PathBuf},
    };

    fn retail_root() -> PathBuf {
        std::env::var_os("MUDCRAB_ANIMATION_DIR")
            .map(PathBuf::from)
            .expect("MUDCRAB_ANIMATION_DIR must point at the extracted character directory")
    }

    fn skeleton_nif_path(root: &Path) -> PathBuf {
        let direct = root.join("character assets/skeleton.nif");
        if direct.is_file() {
            return direct;
        }
        // The animation extraction ships only .hkx files; the matching skeleton NIF sits in
        // the sibling mesh extraction of the same asset tree.
        root.ancestors()
            .map(|base| {
                base.join("bsa-meshes/meshes/actors/character/character assets/skeleton.nif")
            })
            .find(|candidate| candidate.is_file())
            .unwrap_or(direct)
    }

    #[test]
    #[ignore = "requires MUDCRAB_ANIMATION_DIR pointing at the extracted character directory"]
    fn retail_mt_idle_decodes_and_matches_skeleton_nif() {
        let root = retail_root();
        let skeleton_bytes =
            std::fs::read(root.join("character assets/skeleton.hkx")).expect("read skeleton.hkx");
        let male_bytes =
            std::fs::read(root.join("animations/male/mt_idle.hkx")).expect("read male mt_idle.hkx");
        let mut male = decode_clip_with_skeleton(&male_bytes, &skeleton_bytes)
            .expect("decode male mt_idle.hkx");

        println!(
            "male mt_idle: duration {:.6}s, {} frames, {} tracks, {:.3} fps",
            male.duration_seconds,
            male.frame_count,
            male.tracks.len(),
            male.frames_per_second
        );
        assert!(
            (male.duration_seconds - 9.133_333).abs() <= 1e-5,
            "male duration {}",
            male.duration_seconds
        );
        assert_eq!(male.frame_count, 275);
        assert_eq!(male.tracks.len(), 99);
        for track in &male.tracks {
            assert_eq!(
                track.samples.len(),
                275,
                "track {} has {} samples",
                track.bone_index,
                track.samples.len()
            );
            assert!(
                track.bone_name.is_some(),
                "track {} has no bone name",
                track.bone_index
            );
        }

        let first = male.tracks[0].samples[0];
        for sample in &male.tracks[0].samples {
            assert_eq!(
                sample.translation, first.translation,
                "NPC Root translation moves across frames"
            );
            assert_eq!(
                sample.rotation, first.rotation,
                "NPC Root rotation moves across frames"
            );
        }
        for track in &male.tracks {
            for sample in &track.samples {
                let norm = sample
                    .rotation
                    .iter()
                    .map(|value| value * value)
                    .sum::<f32>()
                    .sqrt();
                assert!(
                    (norm - 1.0).abs() <= 1e-6,
                    "track {} rotation norm {norm}",
                    track.bone_index
                );
            }
        }

        // Structural facts the decoder relies on: the binding map is empty (identity) and the
        // clip carries no extracted motion.
        let packfile = Packfile::parse(&male_bytes).expect("parse male mt_idle.hkx");
        let container = animation_container(&packfile).expect("animation container");
        let animation = classes::spline_animation(&packfile, container.animations[0])
            .expect("spline animation");
        assert!(
            animation.extracted_motion.is_none(),
            "mt_idle unexpectedly carries extracted motion"
        );
        let binding = classes::binding(&packfile, container.bindings[0]).expect("binding");
        assert!(
            binding.transform_track_to_bone.is_empty(),
            "mt_idle is expected to use the identity binding map"
        );
        assert_eq!(male.tracks[0].bone_name.as_deref(), Some("NPC Root [Root]"));

        let female_bytes = std::fs::read(root.join("animations/female/mt_idle.hkx"))
            .expect("read female mt_idle.hkx");
        let female = decode_clip_with_skeleton(&female_bytes, &skeleton_bytes)
            .expect("decode female mt_idle.hkx");
        println!(
            "female mt_idle: duration {:.6}s, {} frames, {} tracks, {:.3} fps",
            female.duration_seconds,
            female.frame_count,
            female.tracks.len(),
            female.frames_per_second
        );
        assert_eq!(female.tracks.len(), 99);
        assert!(female.duration_seconds > 0.0);

        let nif_path = skeleton_nif_path(&root);
        let nif = NifFile::open(
            nif_path
                .to_str()
                .expect("skeleton NIF path must be valid UTF-8"),
        )
        .expect("parse skeleton.nif");
        let nif_names: BTreeSet<String> = nif
            .get_nodes()
            .iter()
            .filter_map(|node| {
                nif.header
                    .get_string(node.av.object.name as usize)
                    .ok()
                    .map(str::to_owned)
            })
            .collect();
        let report = bind_clip_to_bones(&mut male, &nif_names);
        assert_eq!(report.exact, 93, "exact bone matches");
        assert_eq!(
            report.aliased,
            vec![
                ("Quiver".to_owned(), "QUIVER".to_owned()),
                ("Shield".to_owned(), "SHIELD".to_owned()),
                ("Weapon".to_owned(), "WEAPON".to_owned()),
            ]
        );
        assert_eq!(
            report.skipped,
            vec![
                "x_NPC LookNode [Look]".to_owned(),
                "x_NPC Rotate [Rot ]".to_owned(),
                "x_NPC Translate [Pos ]".to_owned(),
            ]
        );
        assert_eq!(report.bound(), 96);

        for track in &male.tracks {
            if let Some(name) = &track.bone_name {
                assert!(
                    nif_names.contains(name),
                    "bound bone {name} is not a body node"
                );
            }
        }

        let animated: BTreeSet<String> = male
            .tracks
            .iter()
            .filter_map(|track| track.bone_name.clone())
            .collect();
        let unanimated: Vec<&str> = nif_names
            .iter()
            .filter(|name| !animated.contains(*name))
            .map(String::as_str)
            .collect();
        assert_eq!(unanimated, ["CharacterBumper", "NPC", "skeleton.nif"]);
    }
}
