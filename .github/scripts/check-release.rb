require "json"

def version_key(tag)
  match = /\Av(\d+)\.(\d+)\.(\d+)-(\d+)\z/.match(tag)
  abort "::error::Cannot compare release tag #{tag.inspect}" unless match

  match.captures.map { |part| Integer(part, 10) }
end

candidate = ENV.fetch("RELEASE_TAG")
key = version_key(candidate)
published = JSON.parse(File.read(ARGV.fetch(0))).flatten(1)
previous = published.reject { |release| release.fetch("draft") || release.fetch("prerelease") }
                    .map { |release| release.fetch("tag_name") }

if ARGV[1]
  versions = File.read(ARGV[1]).scan(/^\s*version\s+"(\d+\.\d+\.\d+),(\d+)"\s*$/)
  abort "::error::Cannot determine the current Homebrew cask version" unless versions.size == 1

  previous << "v#{versions.first.join("-")}"
end

previous.each do |tag|
  abort "::error::#{candidate} must be newer than published version #{tag}" unless (key <=> version_key(tag)).positive?
end
