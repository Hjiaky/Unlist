// SPDX-License-Identifier: AGPL-3.0-or-later
fn main() {
    minijinja_embed::embed_templates!("templates");
    #[cfg(windows)] // the icon and the details that Windows shows for the program
    winresource::WindowsResource::new()
        .set_icon("packaging/unlist.ico")
        .set("ProductName", "Unlist")
        .set("FileDescription", "Unlist")
        .compile()
        .expect("the Windows SDK has a resource compiler");
}
