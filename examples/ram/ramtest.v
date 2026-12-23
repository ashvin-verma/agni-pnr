// RAM macro test design (docs/ram_macro.md): a 64 x 16 memory with one read port and a
// 32 x 8 memory with two read ports (lowered to two RAM macros that share the write port).
// mode 0: no write, scattered reads          1: write m[pc], read the word being written
//      2: write a scattered word, read one   3: write m[pc], read the word written last
module ramtest (input clk, input rst, input [1:0] mode,
                output [15:0] q, output [7:0] qa, output [7:0] qb, output reg [15:0] acc, output [5:0] pc_o);
  reg [5:0] pc;
  reg [15:0] lf;
  reg v;
  wire we = mode != 2'd0 && !rst;
  wire [5:0] wa = mode == 2'd2 ? lf[11:6] : pc;
  wire [15:0] wd = mode == 2'd2 ? ~lf : lf;
  wire [5:0] ra = mode == 2'd1 ? pc : mode == 2'd3 ? pc - 6'd1 : lf[5:0];
  assign pc_o = pc;
  always @(posedge clk) begin
    v <= !rst;
    if (rst) begin
      pc <= 6'd0; lf <= 16'hACE1; acc <= 16'd0;
    end else begin
      lf <= {lf[14:0], lf[15] ^ lf[13] ^ lf[12] ^ lf[10]};
      if (mode[0]) pc <= pc + 6'd1;
      if (v) acc <= {acc[14:0], acc[15]} ^ q;
    end
  end
  ram_1r #(.AB(6), .W(16)) m1 (.clk(clk), .we(we), .wa(wa), .wd(wd), .ra(ra), .rd(q));
  ram_2r #(.AB(5), .W(8)) m2 (.clk(clk), .we(we), .wa(wa[4:0]), .wd(wd[7:0] ^ wd[15:8]),
                              .ra1(ra[4:0]), .rd1(qa), .ra2(lf[9:5]), .rd2(qb));
endmodule

// one write port, one read port; a read of the word written at the same edge gives the new data
module ram_1r #(parameter AB = 6, W = 16)
  (input clk, input we, input [AB-1:0] wa, input [W-1:0] wd, input [AB-1:0] ra, output reg [W-1:0] rd);
  reg [W-1:0] m [0:(1 << AB) - 1];
  always @(posedge clk) begin
    if (we) m[wa] <= wd;
    rd <= (we && wa == ra) ? wd : m[ra];
  end
endmodule

module ram_2r #(parameter AB = 5, W = 8)
  (input clk, input we, input [AB-1:0] wa, input [W-1:0] wd,
   input [AB-1:0] ra1, output reg [W-1:0] rd1, input [AB-1:0] ra2, output reg [W-1:0] rd2);
  reg [W-1:0] m [0:(1 << AB) - 1];
  always @(posedge clk) begin
    if (we) m[wa] <= wd;
    rd1 <= (we && wa == ra1) ? wd : m[ra1];
    rd2 <= (we && wa == ra2) ? wd : m[ra2];
  end
endmodule
