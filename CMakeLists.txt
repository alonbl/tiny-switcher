cmake_minimum_required(VERSION 3.25)

include(version.cmake)

project(TinySwitcher VERSION "${TINY_SWITCHER_VERSION}" LANGUAGES NONE)

include(cmake/tiny-switcher-build-config.cmake)
include(cmake/tiny-switcher-build-rust.cmake)
include(cmake/tiny-switcher-build-swift.cmake)

tiny_switcher_build_config_setup()
tiny_switcher_build_rust_setup()
tiny_switcher_build_swift_setup()

add_subdirectory(app)

add_custom_target(
	style
	COMMAND
		${ENV_COMMAND}
			--unset=MAKEFLAGS
			--unset=MFLAGS
			--unset=CARGO_MAKEFLAGS
			--
		"${CARGO}"
			fmt --all
	COMMAND
		"${XCRUN}"
			swift-format format --in-place
			"${CMAKE_SOURCE_DIR}/ui/src/TinySwitcherUI.swift"
	WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
	VERBATIM
)

add_custom_target(
	style-check
	COMMAND
		"${XCRUN}"
			swift-format lint --strict
			"${CMAKE_SOURCE_DIR}/ui/src/TinySwitcherUI.swift"
	VERBATIM
)
