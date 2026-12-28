tiny_switcher_build_rust(
	TARGET runtime-binaries
	PACKAGE tiny-switcher
	BINARIES
		tiny-switcher
		tiny-switcher-hotkey-guard
)
add_custom_target(
	tiny-switcher-bin
	DEPENDS
		runtime-binaries
)
add_custom_target(
	tiny-switcher-hotkey-guard-bin
	DEPENDS
		runtime-binaries
)
