// 16 x 16 TPU with the MNIST program (docs/tpu.md): tpu.v, ROMs from tpu_prog.py.
module tpu16 (input clk, input resetn,
              output out_valid, output [4:0] out_idx, output [3:0] out_class, output [7:0] out_score, output done);
  tpu #(.N(16), .PFX("tpu16")) u (.clk(clk), .resetn(resetn), .out_valid(out_valid), .out_idx(out_idx),
    .out_class(out_class), .out_score(out_score), .done(done));
endmodule
