tiny_switcher_build_rust(
	TARGET tiny-switcher-tools-bin
	PACKAGE tiny-switcher-tools
	BINARY tiny-switcher-tools
)
add_custom_target(
	create-signing-p12
	COMMAND
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
			--create-signing-p12 "${SIGNING_DIRECTORY}"
	DEPENDS
		tiny-switcher-tools-bin
	VERBATIM
	USES_TERMINAL
)
