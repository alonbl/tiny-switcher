find_package(Git REQUIRED)
add_custom_target(
	build-info
	COMMAND
		"${CMAKE_COMMAND}"
			"-DGIT_EXECUTABLE=${GIT_EXECUTABLE}"
			"-DSOURCE_DIRECTORY=${CMAKE_SOURCE_DIR}"
			"-DOUTPUT_DIRECTORY=${CMAKE_CURRENT_BINARY_DIR}"
			"-DVERSION=${TINY_SWITCHER_VERSION}"
			"-DBUILD=${TINY_SWITCHER_BUILD}"
			"-DTINY_SWITCHER_MACOS_MINIMUM=${TINY_SWITCHER_MACOS_MINIMUM}"
			-P "${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-build-info.cmake"
	BYPRODUCTS
		"${CMAKE_CURRENT_BINARY_DIR}/BuildInfo.swift"
		"${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
	VERBATIM
)
set_target_properties(
	build-info
	PROPERTIES
		TINY_SWITCHER_BUILD_INFO "${CMAKE_CURRENT_BINARY_DIR}/BuildInfo.swift"
		TINY_SWITCHER_INFO_PLIST "${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
)

add_subdirectory(src)
add_subdirectory(ui)
add_subdirectory(app)
