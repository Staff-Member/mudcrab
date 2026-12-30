//! `NiBillboardNode`: a node the game turns towards the camera, used for flames and glows.

/// glTF node extra with the authored `billboard_mode` number.
pub const BILLBOARD_EXTRA: &str = "mudcrabBillboard";

/// How a billboard turns. The card faces the node's local +Z and its up is the node's local +Y:
/// the fires of the Bannered Mare carry a quarter turn that stands their cards up this way.
///
/// The meanings are those of `BillboardMode` in the public NIF format description (nif.xml).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillboardTurn {
    /// Modes 1 and 9: only about the node's own up axis, against the camera's view direction.
    AboutUp,
    /// Mode 0: against the view direction, by the smallest turn from the authored rotation.
    FaceView,
    /// Mode 2: against the view direction, with the camera's up.
    FaceViewUpright,
    /// Mode 3: towards the camera's position, by the smallest turn.
    FaceCamera,
    /// Mode 4: towards the camera's position, with the camera's up.
    FaceCameraUpright,
}

impl BillboardTurn {
    /// `None` for a mode whose turn is not known. That includes mode 5, which turns only in the
    /// card's own plane: the description does not say what it lines up with.
    pub fn from_mode(mode: u64) -> Option<Self> {
        match mode {
            0 => Some(Self::FaceView),
            1 | 9 => Some(Self::AboutUp),
            2 => Some(Self::FaceViewUpright),
            3 => Some(Self::FaceCamera),
            4 => Some(Self::FaceCameraUpright),
            // retail-enum: #916 an unknown mode leaves the card as the model places it
            _ => None,
        }
    }
}
