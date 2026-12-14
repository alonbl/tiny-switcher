execute_process(
	COMMAND
		"${GIT_EXECUTABLE}"
			-C "${SOURCE_DIRECTORY}"
			rev-parse --short=12 HEAD
	OUTPUT_VARIABLE GIT_REVISION
	OUTPUT_STRIP_TRAILING_WHITESPACE
	COMMAND_ERROR_IS_FATAL ANY
)
execute_process(
	COMMAND
		"${GIT_EXECUTABLE}"
			-C "${SOURCE_DIRECTORY}"
			diff --quiet HEAD --
	RESULT_VARIABLE changed
	ERROR_VARIABLE error
)
if(changed STREQUAL "1")
	string(APPEND GIT_REVISION "-dirty")
elseif(NOT changed STREQUAL "0")
	message(FATAL_ERROR "Cannot determine Git worktree state: ${error}")
endif()

configure_file(
	"${SOURCE_DIRECTORY}/switcher/app/Info.plist.in"
	"${OUTPUT_DIRECTORY}/Info.plist"
	@ONLY
)
file(
	CONFIGURE
	OUTPUT "${OUTPUT_DIRECTORY}/BuildInfo.swift"
	CONTENT [=[
enum BuildInfo {
  static let version = "@VERSION@"
  static let build = "@BUILD@"
  static let revision = "@GIT_REVISION@"
}
]=]
	@ONLY
)
