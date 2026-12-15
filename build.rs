fn main() {
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("packaging/termicrab.ico");
        resource
            .compile()
            .expect("could not embed the Windows icon resource");
    }
}
