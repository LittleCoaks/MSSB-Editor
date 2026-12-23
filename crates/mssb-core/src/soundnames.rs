//! Names for the sound groups and sound effects the decomp says what they are for.
//!
//! The effects are the ones it names (`SFX_*`, `MENU_SFX_*`, `TM_SOUND_*`) or explains where
//! it plays them. The groups are named for the code that loads their file. The ids are the
//! same in every release.

/// What a sound effect is, by its id.
pub fn effect(id: u16) -> Option<&'static str> {
    Some(match id {
        0x153 => "Bunt",
        0x155 => "Crowd, building up",
        0x156 => "Crowd, cheering",
        0x15A => "Strike",
        0x15B => "Ball",
        0x15C => "Out",
        0x15D => "Safe",
        0x15E => "Game start",
        0x15F => "Pause",
        0x160 => "Game end",
        0x162 => "Walk",
        0x163 => "Hit by pitch, the call",
        0x164 => "Foul",
        0x165 => "Side over",
        0x166 => "Fair",
        0x167 => "Infield fly",
        0x168 => "Slap swing",
        0x169 => "Charge swing",
        0x170 => "Hit by pitch, the ball",
        0x17F => "Ball in the air",
        0x183 => "Hit",
        0x19D => "Star earned",
        0x19E => "Star swing",
        0x1A8 => "Fielding ability",
        0x1A9 => "Star chance",
        0x1B1 | 0x1E6 => "Scout flag lights up",
        0x1B7 => "Menu cursor",
        0x1B8 => "Menu confirm",
        0x1B9 => "Menu cancel",
        0x1BA => "Menu, not allowed",
        0x1BF => "Menu opens",
        0x2ED => "Star Dash, holding the star",
        _ => return None,
    })
}

/// What a sound group is for, by its id. `practice` is true for the file that Practice loads,
/// which has a group 28 of its own.
pub fn group(id: u16, practice: bool) -> Option<&'static str> {
    Some(match id {
        0 => "Dictionary",
        28 if practice => "Practice",
        28 => "Matches and minigames",
        30 => "Common sounds",
        32 => "Menus",
        49 => "Challenge Mode",
        51 => "Minigames",
        53 => "Title screen",
        _ => return None,
    })
}
