//! The keys of a keyboard. Their names are in the user's shortcuts: they do not change.

macro_rules! keys {
    ($($key:ident $name:literal $($other:literal)*;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub(crate) enum Key {
            $($key,)*
        }

        impl Key {
            #[cfg(test)]
            pub(crate) const ALL: &[Self] = &[$(Self::$key,)*];

            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Self::$key => $name,)*
                }
            }

            /// By its name, its sign, or what browsers and winit call it.
            pub(crate) fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name $(| $other)* => Some(Self::$key),)*
                    _ => None,
                }
            }
        }
    };
}

keys! {
    ArrowDown "Down" "⏷" "ArrowDown";
    ArrowLeft "Left" "⏴" "ArrowLeft";
    ArrowRight "Right" "⏵" "ArrowRight";
    ArrowUp "Up" "⏶" "ArrowUp";
    Escape "Escape" "Esc";
    Tab "Tab";
    Backspace "Backspace";
    Enter "Enter" "Return";
    Insert "Insert" "Help";
    Delete "Delete";
    Home "Home";
    End "End";
    PageUp "PageUp";
    PageDown "PageDown";
    Copy "Copy";
    Cut "Cut";
    Paste "Paste";
    Space "Space" " ";
    Colon "Colon" ":";
    Comma "Comma" ",";
    Minus "Minus" "-" "−";
    Period "Period" ".";
    Plus "Plus" "+";
    Equals "Equals" "=" "Equal" "NumpadEqual";
    Semicolon "Semicolon" ";";
    OpenBracket "OpenBracket" "[";
    CloseBracket "CloseBracket" "]";
    OpenCurlyBracket "OpenCurlyBracket" "{";
    CloseCurlyBracket "CloseCurlyBracket" "}";
    Backtick "Backtick" "`" "Backquote" "Grave";
    Backslash "Backslash" "\\";
    Slash "Slash" "/";
    Pipe "Pipe" "|";
    Questionmark "Questionmark" "?";
    Exclamationmark "Exclamationmark" "!";
    Quote "Quote" "'";
    Num0 "0" "Digit0" "Numpad0";
    Num1 "1" "Digit1" "Numpad1";
    Num2 "2" "Digit2" "Numpad2";
    Num3 "3" "Digit3" "Numpad3";
    Num4 "4" "Digit4" "Numpad4";
    Num5 "5" "Digit5" "Numpad5";
    Num6 "6" "Digit6" "Numpad6";
    Num7 "7" "Digit7" "Numpad7";
    Num8 "8" "Digit8" "Numpad8";
    Num9 "9" "Digit9" "Numpad9";
    A "A" "a";
    B "B" "b";
    C "C" "c";
    D "D" "d";
    E "E" "e";
    F "F" "f";
    G "G" "g";
    H "H" "h";
    I "I" "i";
    J "J" "j";
    K "K" "k";
    L "L" "l";
    M "M" "m";
    N "N" "n";
    O "O" "o";
    P "P" "p";
    Q "Q" "q";
    R "R" "r";
    S "S" "s";
    T "T" "t";
    U "U" "u";
    V "V" "v";
    W "W" "w";
    X "X" "x";
    Y "Y" "y";
    Z "Z" "z";
    F1 "F1";
    F2 "F2";
    F3 "F3";
    F4 "F4";
    F5 "F5";
    F6 "F6";
    F7 "F7";
    F8 "F8";
    F9 "F9";
    F10 "F10";
    F11 "F11";
    F12 "F12";
    F13 "F13";
    F14 "F14";
    F15 "F15";
    F16 "F16";
    F17 "F17";
    F18 "F18";
    F19 "F19";
    F20 "F20";
    F21 "F21";
    F22 "F22";
    F23 "F23";
    F24 "F24";
    F25 "F25";
    F26 "F26";
    F27 "F27";
    F28 "F28";
    F29 "F29";
    F30 "F30";
    F31 "F31";
    F32 "F32";
    F33 "F33";
    F34 "F34";
    F35 "F35";
}
