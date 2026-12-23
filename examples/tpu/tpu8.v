// 8 x 8 build for flow smoke tests (random model, tpu_prog.py --synthetic).
module tpu8 (input clk, input resetn,
             output out_valid, output [4:0] out_idx, output [3:0] out_class, output [7:0] out_score, output done);
  tpu #(.N(8), .NCLS(8), .PFX("tpu8")) u (.clk(clk), .resetn(resetn), .out_valid(out_valid), .out_idx(out_idx),
    .out_class(out_class), .out_score(out_score), .done(done));
endmodule
