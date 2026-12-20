//! Words that hold a value for a password field, or may, never go to a model
//! ([`secrets::holds_secret`]). Words that only name such a field are an ordinary request.

use wingsuit_pilot::secrets::{holds_secret, names_secret};

#[test]
fn a_value_said_for_a_secret_field_is_held_back_wherever_it_is_said() {
    for said in [
        "set the password to hunter2 before you click continue",
        "set the password to hunter2 after you click continue",
        "set my PIN to 4321",
        "Set my PIN to 4321.",
        "change your passcode as 9876",
        "put the password field with open sesame",
        "fill in the security code 123 then click pay",
        "enter the CVV 456",
        "type hunter2 into the password field",
        "enter hunter2 in my passphrase",
        "write in the password that hunter2",
        "my passcode is 4321",
        "the password is hunter2",
        "set password hunter2",
        "update my PIN 4321",
        "type into the PIN field 4321",
        "set the password to hunter2, please",
        "change my passcode to 9876 thank you",
        "input the OTP 554433",
        "enter the verification code 8812",
        "change the one-time code to 1122",
        "enter the 2FA code 3344",
        "fill in the CVC box with 999",
        "set the SSN: 123-45-6789",
        "can you set the password hunter2",
        // Held: a value no rule can read out of the words.
        "use hunter2 as the password, hmm, the other one",
        "click continue with hunter2 as the PIN",
        "tap the password field hunter2",
        "log in with my password hunter2",
        "the security code for this card is 123",
        "click the CVV 456",
        "enter the password for my bank",
        // In a longer request, after another job.
        "open Safari and type hunter2 into the password field",
        "open safari, then set my PIN to 4321",
    ] {
        assert!(holds_secret(said), "{said}");
    }
}

#[test]
fn words_that_only_name_a_secret_field_hold_none() {
    for said in [
        "click the password field",
        "show password",
        "forgot password",
        "click in the password field",
        "log in with my password",
        "enter the password and continue",
        "enter your PIN",
        "click the password field to reveal it",
        "open the password manager",
        "click the password field in the login form",
        "show the password reset page",
        "I forgot my password and need a reset",
        "pin this tab, then close the others and open Mail",
        "open Safari",
    ] {
        assert!(!holds_secret(said), "{said}");
    }
}

#[test]
fn pin_is_a_secret_only_as_the_noun() {
    for yes in ["set my PIN to 4321", "enter your pin", "pin code please"] {
        assert!(names_secret(yes), "{yes}");
    }
    for no in ["pin this tab", "save the pinned note", "unpin it"] {
        assert!(!names_secret(no), "{no}");
    }
}
