function(tiny_switcher_build_config_setup)
	set(TINY_SWITCHER_MACOS_MINIMUM "14.0" PARENT_SCOPE)
	set(OUTPUT_ROOT "${CMAKE_BINARY_DIR}/out" CACHE PATH "Output root")
	set(
		ENV_COMMAND
		"${CMAKE_COMMAND}"
			-E env
				"TINY_SWITCHER_VERSION=${TINY_SWITCHER_VERSION}"
				"TINY_SWITCHER_BUILD=${TINY_SWITCHER_BUILD}"
		PARENT_SCOPE
	)
	if(NOT CMAKE_BUILD_TYPE)
		set(CMAKE_BUILD_TYPE Debug CACHE STRING "Debug or Release" FORCE)
	endif()
	if(NOT CMAKE_BUILD_TYPE MATCHES "^(Debug|Release)$")
		message(FATAL_ERROR "CMAKE_BUILD_TYPE must be Debug or Release")
	endif()
	if(NOT APPLE)
		message(FATAL_ERROR "tiny-switcher requires macOS")
	endif()
	if(CMAKE_INSTALL_PREFIX_INITIALIZED_TO_DEFAULT)
		if("$ENV{HOME}" STREQUAL "")
			message(FATAL_ERROR "HOME is required to select the default installation directory")
		endif()
		set(
			CMAKE_INSTALL_PREFIX "$ENV{HOME}/Applications" CACHE PATH
			"Directory containing the installed tiny-switcher.app" FORCE
		)
	endif()
endfunction()
