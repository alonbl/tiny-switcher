cmake_minimum_required(VERSION 3.25)

include(version.cmake)

project(TinySwitcher VERSION "${TINY_SWITCHER_VERSION}" LANGUAGES NONE)

include(cmake/tiny-switcher-build-config.cmake)
include(cmake/tiny-switcher-build-rust.cmake)
include(cmake/tiny-switcher-build-swift.cmake)
include(cmake/tiny-switcher-bundle.cmake)

tiny_switcher_build_config_setup()
tiny_switcher_build_rust_setup()
tiny_switcher_build_swift_setup()
tiny_switcher_bundle_setup()

add_subdirectory(tools)
add_subdirectory(switcher)
add_subdirectory(tests)

file(
	GENERATE
	OUTPUT "${CMAKE_BINARY_DIR}/package.config"
	CONTENT "${OUTPUT_ROOT}\n${TINY_SWITCHER_VERSION}\n${TINY_SWITCHER_BUILD}\n${CMAKE_HOST_SYSTEM_PROCESSOR}\n${TINY_SWITCHER_MACOS_MINIMUM}\n"
)
add_custom_target(
	package-check
	COMMAND
		/bin/bash
			"${CMAKE_SOURCE_DIR}/.github/scripts/check-package.sh" "${CMAKE_BINARY_DIR}"
	DEPENDS
		package
	VERBATIM
)

add_custom_target(
	incremental-check
	COMMAND
		/bin/bash
			"${CMAKE_SOURCE_DIR}/.github/scripts/check-incremental.sh"
			"${CMAKE_BINARY_DIR}" "${CMAKE_BUILD_TYPE}" "${CMAKE_COMMAND}"
	WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
	VERBATIM
	USES_TERMINAL
)

add_custom_target(
	style
	COMMAND
		${CARGO_ENV_COMMAND}
			--
		"${CARGO}"
			fmt --all
	DEPENDS
		swift-style
		test-style
		tools-style
	WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
	VERBATIM
)

add_custom_target(
	rust-style-check
	COMMAND
		${CARGO_ENV_COMMAND}
			--
		"${CARGO}"
			fmt --all -- --check
	WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
	VERBATIM
)

add_custom_target(
	style-check
	DEPENDS
		rust-style-check
		swift-style-check
		test-style-check
		tools-style-check
)
