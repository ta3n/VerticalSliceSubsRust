// Generates the Billing gRPC client (and the server half, used by the integration tests' stub) from the
// contract shared with the .NET services. protoc is vendored so a build needs no system install.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: build scripts are single-threaded; this only affects the protoc lookup below.
    unsafe { std::env::set_var("PROTOC", protoc_bin_vendored::protoc_bin_path()?) };
    tonic_prost_build::configure()
        .build_server(true)
        .build_client(true)
        .compile_protos(&["proto/billing.proto"], &["proto"])?;
    println!("cargo:rerun-if-changed=proto/billing.proto");
    Ok(())
}
