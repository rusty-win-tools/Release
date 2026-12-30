#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod inspect;
mod manifest;
mod report;
mod review;

#[cfg(test)]
mod tests;

fn main() {
    pulse_ui::run("Release", review::Review::new);
}
