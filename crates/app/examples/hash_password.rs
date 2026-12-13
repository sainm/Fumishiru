//! 初期登録用 Argon2id。平文を引数やログに残さず、標準入力の 1 行を読む。
use std::io;

use argon2::password_hash::{rand_core::OsRng, SaltString};
use argon2::{Argon2, PasswordHasher};

fn main() {
    let mut line = String::new();
    if std::env::args_os().len() != 1 || io::stdin().read_line(&mut line).is_err() {
        eprintln!("標準入力からパスワードを 1 行渡してください。");
        std::process::exit(2);
    }
    let password = line.trim_end_matches(['\r', '\n']);
    if password.chars().count() < 12 || password.trim().is_empty() || password.len() > 256 {
        eprintln!("パスワードは 12 文字以上、256 バイト以内で指定してください。");
        std::process::exit(2);
    }
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 のハッシュ生成に失敗");
    println!("{hash}");
}
