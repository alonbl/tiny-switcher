tiny_switcher_build_rust(
	TARGET tiny-switcher-tools-bin
	PACKAGE tiny-switcher-tools
	BINARIES
		tiny-switcher-tools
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

set(icon_source "${CMAKE_CURRENT_SOURCE_DIR}/AppIcon.swift")
set(icon_generator "${CMAKE_CURRENT_BINARY_DIR}/app-icon")
tiny_switcher_build_swift(
	TARGET app-icon-tool
	OUTPUT_BINARY "${icon_generator}"
	SOURCES
		"${icon_source}"
)
set_target_properties(
	app-icon-tool
	PROPERTIES
		TINY_SWITCHER_ICON_GENERATOR "${icon_generator}"
)
add_custom_target(
	tools-style
	COMMAND
		"${XCRUN}"
			swift-format format --in-place "${icon_source}"
	VERBATIM
)
add_custom_target(
	tools-style-check
	COMMAND
		"${XCRUN}"
			swift-format lint --strict "${icon_source}"
	VERBATIM
)
