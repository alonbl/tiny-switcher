require "digest"
require_relative "release-tag"

parts = release_parts(ARGV.fetch(0))
build = parts.pop
version = parts.join(".")
directory = ARGV.fetch(1)
archive = "tiny-switcher-#{version}-#{build}-arm64.zip"
path = File.join(directory, archive)
archives = Dir.children(directory).grep(/\.zip\z/i)
unless archives == [archive] && !File.symlink?(path) && File.file?(path) && File.size?(path)
  abort "::error::Expected exactly one nonempty signed ZIP matching the release tag: #{archive}"
end

values = { "VERSION" => version, "BUILD" => build, "SHA256" => Digest::SHA256.file(path).hexdigest }
template = File.read("Casks/tiny-switcher.rb.in")
unless template.scan(/@(\w+)@/).flatten.sort == values.keys.sort
  abort "::error::Expected one placeholder each for VERSION, BUILD and SHA256"
end
cask = template.gsub(/@(\w+)@/) { values.fetch(Regexp.last_match(1)) }
File.write(File.join(directory, "tiny-switcher.rb"), cask)
puts "archive=#{archive}"
