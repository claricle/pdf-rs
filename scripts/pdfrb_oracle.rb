#!/usr/bin/env ruby
# frozen_string_literal: true

# Regenerates the pdfrb oracle fixtures that the differential harness
# compares against:
#
#   crates/pdf/tests/fixtures/pdfrb56.json          page counts of the 56
#                                                   fixtures in pdfrb's
#                                                   spec/fixtures/pdfs
#   crates/pdf/tests/fixtures/pdfrb56_boxes.json     per-page MediaBox
#   crates/pdf/tests/fixtures/pdfrb_corpus_ops.json  per-page operator
#                                                   histograms over the
#                                                   pdf-testsuite corpus
#
# Usage:
#   ruby -I <pdfrb>/lib scripts/pdfrb_oracle.rb <pdfrb> <eikogram-pdf-rs> [<pdf-testsuite>]

require "json"
require "pdfrb"

pdfrb = ARGV[0] or abort("usage: pdfrb_oracle.rb <pdfrb> <eikogram-pdf-rs> [<pdf-testsuite>]")
repo = ARGV[1] or abort("usage: pdfrb_oracle.rb <pdfrb> <eikogram-pdf-rs> [<pdf-testsuite>]")
suite = ARGV[2]

fixtures = File.join(pdfrb, "spec", "fixtures", "pdfs")
out_dir = File.join(repo, "crates", "pdf", "tests", "fixtures")
abort "no fixtures at #{fixtures}" unless File.directory?(fixtures)
abort "no output directory at #{out_dir}" unless File.directory?(out_dir)

names = Dir.glob(File.join(fixtures, "**", "*.pdf"))
           .map { |path| path.delete_prefix("#{fixtures}/") }
           .sort

counts = {}
boxes = {}
names.each do |name|
  document = Pdfrb.open(File.join(fixtures, name))
  pages = document.pages.to_a
  counts[name] = { "pages" => pages.length }
  boxes[name] = pages.map { |page| (page.media_box || []).map(&:to_f) }
end

File.write(File.join(out_dir, "pdfrb56.json"), "#{JSON.pretty_generate(counts)}\n")
File.write(File.join(out_dir, "pdfrb56_boxes.json"), "#{JSON.pretty_generate(boxes)}\n")
puts "wrote #{names.length} pdfrb fixtures"

if suite
  corpus = File.join(suite, "corpus")
  abort "no corpus at #{corpus}" unless File.directory?(corpus)

  ops = {}
  Dir.glob(File.join(corpus, "**", "*.pdf")).sort.each do |path|
    relative = path.delete_prefix("#{corpus}/")
    begin
      document = Pdfrb.open(path)
      ops[relative] = document.pages.map do |page|
        histogram = Hash.new(0)
        Pdfrb::Content::Parser.parse(page.decoded_content).each_invocation do |operator, _operands|
          histogram[operator.name] += 1
        end
        histogram
      end
    rescue StandardError => error
      ops[relative] = { "error" => error.class.to_s }
    end
  end
  File.write(File.join(out_dir, "pdfrb_corpus_ops.json"), "#{JSON.pretty_generate(ops)}\n")
  puts "wrote #{ops.length} corpus operator histograms"
end
