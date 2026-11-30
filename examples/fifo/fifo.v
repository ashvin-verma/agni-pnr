// Plain synchronous FIFO, written for this repo (not third-party): the size
// probe around the 2,000-net threshold. 64 entries of W bits.
module fifo #(parameter W = 12) (
  input clk, input rst, input wr, input rd, input [W-1:0] din,
  output [W-1:0] dout, output full, output empty);
  reg [W-1:0] mem [0:63];
  reg [6:0] wp, rp;
  assign empty = wp == rp;
  assign full = wp[5:0] == rp[5:0] && wp[6] != rp[6];
  assign dout = mem[rp[5:0]];
  always @(posedge clk) begin
    if (wr && !full) mem[wp[5:0]] <= din;
    if (rst) begin wp <= 0; rp <= 0; end
    else begin
      if (wr && !full) wp <= wp + 1;
      if (rd && !empty) rp <= rp + 1;
    end
  end
endmodule
