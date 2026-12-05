require "minitest/autorun"
require "tmpdir"
require "fileutils"
require "open3"
require_relative "../release-notes"

class PublishTest < Minitest::Test
  SCRIPT = File.expand_path("../publish", __dir__)

  def setup
    @tmp = Dir.mktmpdir("cpr-publish-test")
    @repo = File.join(@tmp, "repo")
    @remote = File.join(@tmp, "remote.git")
    @bin = File.join(@tmp, "bin")
    FileUtils.mkdir_p([@repo, @bin, File.join(@repo, "release")])
    @env = {
      "GIT_CONFIG_GLOBAL" => File::NULL, "GIT_CONFIG_NOSYSTEM" => "1",
      "GIT_AUTHOR_NAME" => "Synthetic Test", "GIT_COMMITTER_NAME" => "Synthetic Test",
      "GIT_AUTHOR_EMAIL" => "test@users.noreply.github.com",
      "GIT_COMMITTER_EMAIL" => "test@users.noreply.github.com",
      "PATH" => "#{@bin}:#{ENV.fetch("PATH")}"
    }
    # Only gh is mocked. Git fetch/tag/push run against a disposable local bare repo.
    File.write(File.join(@bin, "gh"), <<~SH)
      #!/bin/sh
      case "$1" in
        auth) exit 0 ;;
        repo) echo example/test ;;
        workflow) exit 0 ;;
        api) exit 0 ;;
        *) exit 1 ;;
      esac
    SH
    FileUtils.chmod(0755, File.join(@bin, "gh"))
    command("git", "init", "--bare", "--quiet", @remote)
    git("init", "--quiet", "-b", "main")
    git("config", "user.name", "Synthetic Test")
    git("config", "user.email", "test@users.noreply.github.com")
    File.write(File.join(@repo, "release/version.yaml"), "version: \"0.1.0\"\n")
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.0\n\nInitial\n")
    File.write(File.join(@repo, "source.txt"), "unchanged\n")
    %w[release/toolchains.rb release/release-metadata.rb release/release-notes.rb release/platforms.yaml backend/rust-toolchain.toml deploy/Dockerfile].each do |path|
      FileUtils.mkdir_p(File.dirname(File.join(@repo, path)))
      FileUtils.cp(File.join(File.expand_path("../..", __dir__), path), File.join(@repo, path))
    end
    git("add", ".")
    git("commit", "--quiet", "-m", "initial")
    git("remote", "add", "origin", @remote)
    git("push", "--quiet", "-u", "origin", "main")
  end

  def teardown
    FileUtils.remove_entry(@tmp)
  end

  def test_unstaged_and_staged_notes_are_published_with_version
    [false, true].each do |staged|
      version = staged ? "0.1.2" : "0.1.1"
      notes = "# v#{version}\n\nSynthetic update\n"
      File.write(File.join(@repo, "release/notes.md"), notes)
      git("add", "release/notes.md") if staged
      output, status = publish(version)
      assert status.success?, output
      frozen = git("show", "v#{version}:release/notes.md")
      assert_equal "Synthetic update", ReleaseNotes.manual_body(frozen)
      assert_includes frozen, ReleaseNotes::START
      assert_includes frozen, "ghcr.io/example/test:#{version}"
      assert_includes frozen, "initial"
      assert_includes output, frozen.strip
      assert_equal "version: \"#{version}\"\n", git("show", "v#{version}:release/version.yaml")
      assert_equal "", git("status", "--porcelain")
      assert_equal git("rev-parse", "HEAD"), git("rev-parse", "origin/main")
    end
  end

  def test_preparing_a_version_preserves_the_published_channel_table
    published = "published:\n  '0':\n    stable: 0.1.0\n"
    File.write(File.join(@repo, "release/version.yaml"), "version: \"0.1.0\"\n" + published)
    git("add", "release/version.yaml")
    git("commit", "--quiet", "-m", "seed published channel")
    git("push", "--quiet")
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    output, status = publish("0.1.1")
    assert status.success?, output
    assert_equal "version: \"0.1.1\"\n" + published, git("show", "v0.1.1:release/version.yaml")
  end

  def test_rejects_clean_wrong_or_empty_notes_without_mutating_history
    initial = git("rev-parse", "HEAD")
    [nil, "# v9.9.9\n\nWrong\n", "# v0.1.1\n\n"].each do |notes|
      File.write(File.join(@repo, "release/notes.md"), notes) if notes
      output, status = publish("0.1.1")
      refute status.success?, output
      assert_equal initial, git("rev-parse", "HEAD")
      assert_equal "", git("tag", "--list")
      assert_equal "version: \"0.1.0\"\n", File.read(File.join(@repo, "release/version.yaml"))
    end
  end

  def test_rejects_unrelated_staged_and_unstaged_changes
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    File.write(File.join(@repo, "source.txt"), "pending implementation\n")
    [false, true].each do |staged|
      git("add", "source.txt") if staged
      output, status = publish("0.1.1")
      refute status.success?, output
      assert_equal "", git("tag", "--list")
      assert_equal "version: \"0.1.0\"\n", File.read(File.join(@repo, "release/version.yaml"))
    end
  end

  def test_normalizes_one_tag_prefix_before_creating_metadata_and_refs
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    output, status = publish("vv0.1.1")
    refute status.success?, output
    assert_equal "", git("tag", "--list")
    output, status = publish("v0.1.1")
    assert status.success?, output
    assert_equal "v0.1.1\n", git("tag", "--list")
    assert_equal "version: \"0.1.1\"\n", git("show", "v0.1.1:release/version.yaml")
  end

  def test_check_preserves_files_refs_index_and_remote
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nSynthetic update\n")
    before = [git("show-ref"), git("ls-remote", "origin"), File.binread(File.join(@repo, ".git/index"))]
    output, status = publish("--check", "0.1.1")
    assert status.success?, output
    assert_includes output, "Preflight passed"
    assert_equal before, [git("show-ref"), git("ls-remote", "origin"), File.binread(File.join(@repo, ".git/index"))]
    assert_equal "version: \"0.1.0\"\n", File.read(File.join(@repo, "release/version.yaml"))
  end

  def test_release_baselines_follow_public_release_channels
    tags = %w[v1.0.0 v1.1.0-rc.1 v1.1.0-rc.2 v1.1.0-exp.1 v1.1.0 v1.2.0-rc.1]
    releases = tags.map { |tag| public_release(tag) }
    releases << public_release("v1.2.0").merge("draft" => true)
    reachable = tags + %w[v1.2.0 v1.1.1]
    assert_equal "v1.0.0", ReleaseNotes.previous_tag("1.1.0", releases, reachable)
    assert_equal "v1.1.0-rc.2", ReleaseNotes.previous_tag("1.1.0-rc.3", releases, reachable)
    assert_equal "v1.1.0-exp.1", ReleaseNotes.previous_tag("1.1.0-exp.2", releases, reachable)
    assert_equal "v1.1.0", ReleaseNotes.previous_tag("1.1.0-exp.1", releases, reachable)
    assert_equal "v1.1.0", ReleaseNotes.previous_tag("1.2.0", releases, reachable)
    assert_nil ReleaseNotes.previous_tag("1.0.0", releases, reachable)
    assert_nil ReleaseNotes.previous_tag("1.2.0", releases, [])
  end

  def test_generated_notes_include_missing_prs_and_direct_changes_once
    git("tag", "v0.1.0")
    File.write(File.join(@repo, "source.txt"), "first change\n")
    git("commit", "-qam", "fix: native update (#7)")
    File.write(File.join(@repo, "source.txt"), "direct change\n")
    git("commit", "-qam", "fix: direct update")
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1-rc.1\n\nRC notes\n")
    git("commit", "-qam", "chore: metadata only")
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nManual description\n")
    generator = notes_generator([public_release("v0.1.0")])
    body = Dir.chdir(@repo) { generator.prepare("0.1.1") }
    assert_includes body, "Manual description"
    assert_includes body, "Native improvement"
    assert_includes body, "https://github.com/example/test/pull/7"
    assert_includes body, "fix: direct update"
    refute_includes body, "chore: metadata only"
    assert_includes body, "compare/v0.1.0...v0.1.1"
    assert_includes body, "keyless Cosign"
    File.write(File.join(@repo, "release/notes.md"), body)
    assert_equal body, Dir.chdir(@repo) { generator.prepare("0.1.1") }
    assert_equal body.lines.drop(1).join.strip + "\n", Dir.chdir(@repo) { ReleaseNotes.body("0.1.1") }
  end

  def test_missing_published_tag_and_invalid_frozen_notes_fail_closed
    File.write(File.join(@repo, "release/notes.md"), "# v0.1.1\n\nManual notes\n")
    error = assert_raises(RuntimeError) do
      Dir.chdir(@repo) { notes_generator([public_release("v0.1.0")]).prepare("0.1.1") }
    end
    assert_includes error.message, "missing locally"
    assert_raises(RuntimeError) { Dir.chdir(@repo) { ReleaseNotes.body("0.1.1") } }
    ["#{ReleaseNotes::START}\nincomplete", "#{ReleaseNotes::FINISH}\n#{ReleaseNotes::START}",
     "#{ReleaseNotes::START}\n#{ReleaseNotes::FINISH}\ntrailing"].each do |invalid|
      assert_raises(RuntimeError) { ReleaseNotes.manual_body("# v0.1.1\n\nManual\n#{invalid}") }
    end
  end

  def test_backend_validation_summary_enforces_quality_and_reuse_evidence
    workflow = YAML.load_file(File.expand_path("../../.github/workflows/release.yml", __dir__))
    job = workflow.fetch("jobs").fetch("backend-validation")
    script = job.fetch("steps").first.fetch("run")
    summary = File.join(@tmp, "summary.md")
    %w[success failure cancelled skipped].each do |quality|
      [true, false].each do |run_backend|
        ["", "https://example.invalid/jobs/1"].each do |url|
          environment = { "QUALITY_RESULT" => quality, "RUN_BACKEND" => run_backend.to_s,
                          "SOURCE_SHA" => "a" * 40, "EVIDENCE_URL" => url, "GITHUB_STEP_SUMMARY" => summary }
          _, status = Open3.capture2e(environment, "bash", "-e", "-c", script)
          assert_equal quality == "success" && (run_backend || !url.empty?), status.success?
        end
      end
    end
  end

  def public_release(tag)
    { "tag_name" => tag, "draft" => false, "prerelease" => ReleaseMetadata.prerelease?(tag) }
  end

  def notes_generator(releases)
    generator = ReleaseNotes::Generator.new("example/test")
    generator.define_singleton_method(:api) do |path, data: nil, paginate: false|
      case path
      when "releases?per_page=100" then releases
      when "releases/generate-notes" then { "body" => "## What's Changed" }
      when "pulls/7" then { "merged" => true, "title" => "Native improvement", "user" => { "login" => "contributor" } }
      else raise "Unexpected GitHub read: #{path}"
      end
    end
    generator
  end

  def publish(*arguments)
    Open3.capture2e(@env, "bash", SCRIPT, *arguments, chdir: @repo)
  end

  def git(*args)
    command("git", *args)
  end

  def command(*args)
    output, status = Open3.capture2e(@env, *args, chdir: @repo)
    assert status.success?, output
    output
  end
end
