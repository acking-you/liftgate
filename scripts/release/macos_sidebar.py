"""Keep the Sidebar package and Developer ID signing jobs in sync."""

FFI = "libliftgate_sidebar_ffi.dylib"
FRAMEWORKS = ("App", "FlutterMacOS", "cnativeapi", "objective_c")


def sidebar_frameworks(directory):
    # Stop at packaging if a dependency changes the set of code we must sign.
    expected = {FFI, *(f"{name}.framework" for name in FRAMEWORKS)}
    actual = {item.name for item in directory.iterdir()}
    if actual != expected:
        raise ValueError(f"Sidebar Frameworks changed. Missing {sorted(expected - actual)}, "
                         f"unexpected {sorted(actual - expected)}")
    for name in FRAMEWORKS:
        framework = directory / f"{name}.framework"
        yield framework, framework / name
