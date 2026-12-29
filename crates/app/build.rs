//! Gives the program its icon and version details.

fn main() {
    println!("cargo:rerun-if-changed=icons/app.ico");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("icons/app.ico")
        .set("ProductName", "LolRecorder")
        .set("FileDescription", "LolRecorder")
        .set("LegalCopyright", "GPL-3.0-or-later");
    resource.compile().expect("could not embed the icon");
}
