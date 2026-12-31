// A release build on Windows is a window program: no console flashing up behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    // Archives named on the command line, or the file manager's Extract here / Compress.
    let mut arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if let Err(error) =
        rz_app::update_runtime::begin_startup(&mut arguments, env!("CARGO_PKG_VERSION"))
    {
        eprintln!("RustZIP could not confirm update startup: {error}");
        std::process::exit(1);
    }
    match rz_app::update_runtime::recover_before_startup() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            eprintln!("RustZIP could not recover an interrupted update: {error}");
            return;
        }
    }
    let launch = rustzip_gui::launch::parse_args(arguments);
    let ipc_endpoint = rz_app::single_instance::default_endpoint("rustzip");
    if rz_app::single_instance::try_send(&ipc_endpoint, &launch.encode_ipc()).unwrap_or(false) {
        return;
    }
    // Without the icon assets every icon in the kit's controls is silently blank.
    let app = gpui_kit::application().with_assets(rustzip_gui::assets::AppAssets);
    let (launch_tx, opened_by_system) = rustzip_gui::listen_for_open_urls(&app);
    let _single_instance =
        rz_app::single_instance::SingleInstanceGuard::bind(&ipc_endpoint, move |payload| {
            if let Some(request) = rustzip_gui::launch::Launch::decode_ipc(&payload) {
                let _ = launch_tx.send(request);
            }
        })
        .ok();
    app.run(move |cx| {
        let _keep_alive = &_single_instance;
        gpui_kit::init(cx);
        rustzip_gui::install_app_actions(cx);
        rustzip_gui::forward_open_urls(opened_by_system, cx);
        rustzip_gui::open_main_window(launch, cx);
        cx.activate(true);
    });
}
